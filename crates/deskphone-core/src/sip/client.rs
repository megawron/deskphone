use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use anyhow::{anyhow, Result};
use tokio::sync::{mpsc, Mutex, Notify};
use tokio::time::Instant;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::provider::network::{
    format_host_port, format_sip_host, resolve_socket_addr, strip_ipv6_brackets,
};
use crate::rtp::{RtpSession, SdesCryptoAttribute, SrtpContext, SrtpMode, SrtpSuite};
use super::blf::BlfState;
use super::digest::DigestAuth;
use super::message::{extract_uri, extract_user, SipMessage, SipMessageType};
use super::sdp::{MediaDirection, SdpSession};
use super::stun::parse_via_nat_address;
use super::transport::{SipTransport, SipTransportKind, TransportEvent};

pub const SWYX_USER_AGENT: &str = concat!(
    "SwyxIt!/14.20.0 (Language=Deutsch) (LineMgr=CLMgr.exe/14.21) (OS=Linux) (Deskphone/",
    env!("CARGO_PKG_VERSION"),
    ")"
);
pub const ALLOW_METHODS: &str =
    "INVITE, ACK, CANCEL, BYE, NOTIFY, REFER, OPTIONS, INFO, SUBSCRIBE, MESSAGE, UPDATE";
/// Only advertise extensions that are actually implemented. Session timers (`timer`)
/// and reliable provisional responses (`100rel` / PRACK) are NOT implemented.
pub const SUPPORTED_FEATURES: &str = "replaces";

/// Maximum ringing time for outgoing calls before we CANCEL ourselves
const MAX_RING_TIME: Duration = Duration::from_secs(180);
/// RFC 3261 Timer T1 (RTT estimate)
const T1: Duration = Duration::from_millis(500);
/// RFC 3261 Timer T2
const T2: Duration = Duration::from_secs(4);
/// RFC 5626 CRLF NAT keepalive interval
const NAT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(25);

/// Generates a globally unique SIP Call-ID (usable before the call is placed,
/// so UIs can correlate all events of an outgoing call).
pub fn generate_call_id() -> String {
    Uuid::new_v4().simple().to_string()
}

fn new_branch() -> String {
    format!("z9hG4bK{}", Uuid::new_v4().simple())
}

fn new_tag() -> String {
    format!("{:x}", rand::random::<u64>())
}

fn header_has_tag(header: &str) -> bool {
    let params = match header.rfind('>') {
        Some(idx) => &header[idx + 1..],
        None => header,
    };
    params.split(';').any(|p| p.trim().starts_with("tag="))
}

fn tag_of(header: &str) -> Option<String> {
    let params = match header.rfind('>') {
        Some(idx) => &header[idx + 1..],
        None => header,
    };
    params
        .split(';')
        .find_map(|p| p.trim().strip_prefix("tag=").map(|t| t.to_string()))
}

fn add_tag(header: &str, tag: &str) -> String {
    if header_has_tag(header) {
        header.to_string()
    } else {
        format!("{};tag={}", header, tag)
    }
}

fn request_uri(m: &SipMessage) -> String {
    match &m.msg_type {
        SipMessageType::Request { uri, .. } => uri.clone(),
        _ => String::new(),
    }
}

fn reason_phrase(m: &SipMessage) -> String {
    match &m.msg_type {
        SipMessageType::Response { reason, .. } => reason.clone(),
        _ => String::new(),
    }
}

fn matches_cseq(m: &SipMessage, cseq: u32, method: &str) -> bool {
    m.cseq()
        .map(|(n, me)| n == cseq && me.eq_ignore_ascii_case(method))
        .unwrap_or(false)
}

/// Escapes characters that are not allowed in the user part of a SIP URI
fn escape_user(user: &str) -> String {
    user.replace('#', "%23")
}

/// Splits a comma-separated `Record-Route` header value into individual route entries,
/// respecting quoted strings and `<...>` URI brackets.
fn parse_record_route_list(header: Option<&str>) -> Vec<String> {
    let Some(raw) = header else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    let mut cur = String::new();
    let mut in_angles = false;
    let mut in_quotes = false;
    for ch in raw.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                cur.push(ch);
            }
            '<' if !in_quotes => {
                in_angles = true;
                cur.push(ch);
            }
            '>' if !in_quotes => {
                in_angles = false;
                cur.push(ch);
            }
            ',' if !in_quotes && !in_angles => {
                let item = cur.trim();
                if !item.is_empty() {
                    entries.push(item.to_string());
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let tail = cur.trim();
    if !tail.is_empty() {
        entries.push(tail.to_string());
    }
    entries
}

fn apply_route_set(msg: &mut SipMessage, route_set: &[String]) {
    if !route_set.is_empty() {
        msg.set_header("Route", &route_set.join(", "));
    }
}

/// Parses an optional outbound proxy (`"proxy.example.org"`, `"proxy.example.org:5061"`,
/// `"[::1]:5061"`, `"sip:proxy.example.org:5060"`) into `(host, port)`.
fn parse_proxy_host_port(raw: &str, default_port: u16) -> Option<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let no_scheme = trimmed
        .strip_prefix("sips:")
        .or_else(|| trimmed.strip_prefix("sip:"))
        .unwrap_or(trimmed)
        .split(';')
        .next()
        .unwrap_or(trimmed)
        .trim();

    if let Some(rest) = no_scheme.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        let after = &rest[end + 1..];
        let port = after
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|&p| p > 0)
            .unwrap_or(default_port);
        return Some((host.to_string(), port));
    }

    if let Some((h, p_str)) = no_scheme.rsplit_once(':') {
        if !h.contains(':') && !h.is_empty() {
            if let Ok(port) = p_str.parse::<u16>() {
                if port > 0 {
                    return Some((h.to_string(), port));
                }
            }
        }
    }

    Some((strip_ipv6_brackets(no_scheme).to_string(), default_port))
}

/// Picks the preferred SDES-SRTP crypto attribute from a peer's SDP offer (`80`-bit preferred).
fn pick_preferred_crypto(attrs: &[SdesCryptoAttribute]) -> Option<&SdesCryptoAttribute> {
    attrs
        .iter()
        .find(|a| a.suite == SrtpSuite::AesCm128HmacSha1_80)
        .or_else(|| attrs.first())
}

/// Matches a peer's SDP answer `a=crypto:` back to the corresponding local offer we sent.
fn match_answer_crypto<'a>(
    local_offers: &'a [SdesCryptoAttribute],
    peer_attrs: &'a [SdesCryptoAttribute],
) -> Option<(&'a SdesCryptoAttribute, &'a SdesCryptoAttribute)> {
    for peer in peer_attrs {
        if let Some(local) = local_offers
            .iter()
            .find(|l| l.tag == peer.tag && l.suite == peer.suite)
        {
            return Some((local, peer));
        }
    }
    for peer in peer_attrs {
        if let Some(local) = local_offers.iter().find(|l| l.suite == peer.suite) {
            return Some((local, peer));
        }
    }
    None
}

/// Reads the first non-loopback hardware MAC address (`XX-XX-XX-XX-XX-XX`) for the Swyx `User-Agent`.
fn detect_local_mac() -> String {
    if let Ok(entries) = std::fs::read_dir("/sys/class/net") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str == "lo" || name_str.starts_with("docker") || name_str.starts_with("veth") {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(entry.path().join("address")) {
                let trimmed = raw.trim();
                if trimmed.len() == 17 && trimmed != "00:00:00:00:00:00" {
                    return trimmed.replace(':', "-").to_ascii_uppercase();
                }
            }
        }
    }
    "02-00-11-22-33-44".to_string()
}

/// Human readable reason for a failed outgoing call
pub fn sip_failure_reason(code: u16, phrase: &str) -> String {
    match code {
        404 | 604 => "Number not found (404)".into(),
        480 => "Recipient unavailable (480)".into(),
        486 | 600 => "Line busy (486)".into(),
        487 => "Call canceled".into(),
        408 => "No answer (408)".into(),
        403 => "Call rejected by server (403)".into(),
        415 | 488 | 606 => "No common audio codec or media profile (488)".into(),
        603 => "Call declined (603)".into(),
        401 | 407 => "SIP server authentication failed".into(),
        484 => "Incomplete number (484)".into(),
        503 => "Phone system unavailable (503)".into(),
        _ => format!("Call failed: SIP {} {}", code, phrase),
    }
}

/// Builds a response mirroring Via/From/To/Call-ID/CSeq of the request
fn response_for(req: &SipMessage, code: u16, reason: &str) -> SipMessage {
    let mut r = SipMessage::new_response(code, reason);
    for h in ["Via", "From", "To", "Call-ID", "CSeq"] {
        if let Some(v) = req.get_header(h) {
            r.set_header(h, v);
        }
    }
    r
}

/// ACK for a non-2xx final response to an INVITE (RFC 3261 §17.1.1.3):
/// same Request-URI and Via branch as the INVITE, To taken from the response.
fn ack_for_non2xx(invite: &SipMessage, resp: &SipMessage) -> SipMessage {
    let mut ack = SipMessage::new_request("ACK", &request_uri(invite));
    for h in ["Via", "From", "Call-ID", "Route"] {
        if let Some(v) = invite.get_header(h) {
            ack.set_header(h, v);
        }
    }
    ack.set_header("Max-Forwards", "70");
    if let Some(to) = resp.get_header("To").or_else(|| invite.get_header("To")) {
        ack.set_header("To", to);
    }
    let n = invite.cseq().map(|(n, _)| n).unwrap_or(1);
    ack.set_header("CSeq", &format!("{} ACK", n));
    ack
}

/// CANCEL for a pending INVITE (RFC 3261 §9.1)
fn cancel_for(invite: &SipMessage) -> SipMessage {
    let mut cancel = SipMessage::new_request("CANCEL", &request_uri(invite));
    for h in ["Via", "From", "To", "Call-ID", "Route"] {
        if let Some(v) = invite.get_header(h) {
            cancel.set_header(h, v);
        }
    }
    cancel.set_header("Max-Forwards", "70");
    let n = invite.cseq().map(|(n, _)| n).unwrap_or(1);
    cancel.set_header("CSeq", &format!("{} CANCEL", n));
    cancel
}

/// Applies a remote SDP (answer or offer) to an RTP session. Returns the parsed SDP.
fn apply_remote_sdp(rtp: &RtpSession, body: &str) -> Option<SdpSession> {
    let sdp = SdpSession::parse_answer(body).ok()?;
    if let (Some(ip), Some(port)) = (sdp.remote_ip, sdp.remote_port) {
        if !ip.is_unspecified() && port != 0 {
            rtp.set_remote_codec(SocketAddr::new(ip, port), sdp.selected_codec);
        }
    }
    if let Some(pt) = sdp.dtmf_payload_type {
        rtp.set_dtmf_config(pt, sdp.dtmf_clock_rate);
    }
    if !sdp.has_supported_codec {
        warn!("Remote peer offered no supported audio codec (Opus / G.722 / G.711) - audio may be missing");
    }
    Some(sdp)
}

/// Determines the registration lifetime granted by the registrar
fn granted_expires(resp: &SipMessage, requested: u32, advertised: SocketAddr) -> u32 {
    let needle = format_host_port(&advertised.ip().to_string(), advertised.port());
    if let Some(contacts) = resp.get_header("Contact") {
        for c in contacts.split(',') {
            if c.contains(&needle) {
                if let Some(v) = c
                    .split(';')
                    .find_map(|p| p.trim().strip_prefix("expires="))
                    .and_then(|v| v.trim().parse::<u32>().ok())
                {
                    return v;
                }
            }
        }
    }
    resp.get_header("Expires")
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(requested)
}

#[derive(Debug, Clone)]
pub struct IncomingDialogInfo {
    pub call_id: String,
    pub from: String,
    pub to: String,
    /// Caller header resolved for UI/display (e.g. via `P-Asserted-Identity` or `;x-ippbx-ext=`)
    pub caller_display: String,
    pub via: String,
    pub cseq: String,
    pub sdp: String,
    pub source_addr: SocketAddr,
    /// Our To-tag (identical in 180 Ringing and the final response)
    pub local_tag: String,
    pub record_route: Option<String>,
    /// Remote target (Contact URI of the INVITE)
    pub contact: Option<String>,
    /// Serialized 180 Ringing (re-sent on INVITE retransmissions)
    pub ringing: Vec<u8>,
}

/// SwyxWare / IpPbxSrv line metadata required for SwyxWare-compatible call signaling
/// (`To` with `;user=phone;x-sendingcomplete`, `P-Preferred-Identity`, `X-IPPBX*`, `Event: x-ippbx`).
#[derive(Debug, Clone)]
pub struct SwyxLineContext {
    /// Own primary internal extension (e.g. `"100"`), sent in `P-Preferred-Identity`
    pub own_extension: String,
    /// Display name of the logged-in user (e.g. `"Mustermann M. 100"`)
    pub display_name: Option<String>,
    /// Swyx `UserId` (`X-IPPBXOrigUserID`, e.g. `42`)
    pub user_id: i32,
    /// Swyx `SiteId` (`X-IPPBXOrigSiteID`, e.g. `1`, must be > 0)
    pub site_id: i32,
}

#[derive(Debug, Clone)]
pub struct SipConfig {
    pub server_ip: String,
    pub server_port: u16,
    pub username: String,
    pub password: String, // PSK or SIP password
    pub realm: String,
    pub local_ip: String,
    pub local_port: u16,
    /// When `true`, sends the SwyxIt! `User-Agent` format required by SwyxWare's
    /// `SDeviceInfo::ParseSIPUserAgentString`. For standard SIP / Asterisk servers,
    /// sends an honest `Deskphone/<version>` header without hardware MAC information.
    pub swyx_compat: bool,
    /// Signaling transport protocol (`UDP`, `TCP`, or `TLS`/`SIPS`).
    pub transport: SipTransportKind,
    /// Media encryption mode (`Disabled`, `Optional` = automatic over TLS, `Required`).
    pub srtp: SrtpMode,
    /// Optional Digest authentication username when different from SIP URI `username`
    /// (e.g. Deutsche Telekom, Easybell, Placetel, NFON, 3CX trunks).
    pub auth_username: Option<String>,
    /// Optional outbound SIP proxy (`host` or `host:port`) when signaling connects to a
    /// different endpoint than the SIP domain / `server_ip` (also used for DNS-SRV targets).
    pub outbound_proxy: Option<String>,
    /// Optional STUN server (`host[:port]`) for public NAT address discovery on SIP & RTP UDP sockets.
    pub stun_server: Option<String>,
    /// Opt-in flag to accept self-signed / untrusted TLS certificates (default: `false`).
    pub tls_allow_invalid_certs: bool,
}

impl Default for SipConfig {
    fn default() -> Self {
        Self {
            server_ip: "127.0.0.1".to_string(),
            server_port: 5060,
            username: String::new(),
            password: String::new(),
            realm: "127.0.0.1".to_string(),
            local_ip: "127.0.0.1".to_string(),
            local_port: 50600,
            swyx_compat: false,
            transport: SipTransportKind::Udp,
            srtp: SrtpMode::Optional,
            auth_username: None,
            outbound_proxy: None,
            stun_server: None,
            tls_allow_invalid_certs: false,
        }
    }
}

impl SipConfig {
    /// Returns the Digest authentication username (falling back to `self.username`).
    pub fn auth_user(&self) -> &str {
        self.auth_username
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.username)
    }

    /// Returns the SIP URI user part with `{` and `}` percent-encoded as `%7b` and `%7d`,
    /// as expected by SwyxWare for `SipRegisterId` GUIDs.
    pub fn uri_user(&self) -> String {
        self.username.replace('{', "%7b").replace('}', "%7d")
    }

    /// Returns the SIP `User-Agent` header for this connection.
    pub fn user_agent(&self) -> String {
        if self.swyx_compat {
            format!(
                "SwyxIt!/14.20.0 (Language=Deutsch) (LineMgr=CLMgr.exe/14.21) (OS=Windows 7) (IP={}) (MAC={}) (CtiMaster=No)",
                self.local_ip,
                detect_local_mac()
            )
        } else {
            concat!("Deskphone/", env!("CARGO_PKG_VERSION")).to_string()
        }
    }

    /// Our address-of-record (`sip:<user>@<realm>`), IPv6-bracket safe.
    pub fn local_aor(&self) -> String {
        format!("sip:{}@{}", self.uri_user(), format_sip_host(&self.realm))
    }

    /// Formats a Contact header for the given advertised signaling socket address.
    pub fn contact_header_for(&self, advertised: SocketAddr) -> String {
        let host_port = format_host_port(&advertised.ip().to_string(), advertised.port());
        match self.transport.uri_param() {
            Some(tp) => format!("<sip:{}@{};transport={}>", self.uri_user(), host_port, tp),
            None => format!("<sip:{}@{}>", self.uri_user(), host_port),
        }
    }

    /// Our Contact header using configured `local_ip:local_port`.
    pub fn contact_header(&self) -> String {
        let host_port = format_host_port(&self.local_ip, self.local_port);
        match self.transport.uri_param() {
            Some(tp) => format!("<sip:{}@{};transport={}>", self.uri_user(), host_port, tp),
            None => format!("<sip:{}@{}>", self.uri_user(), host_port),
        }
    }

    /// Formats a `Via` header for the active transport and advertised socket address.
    pub fn via_for(&self, advertised: SocketAddr, branch: &str) -> String {
        let host_port = format_host_port(&advertised.ip().to_string(), advertised.port());
        match self.transport {
            SipTransportKind::Udp => format!("SIP/2.0/UDP {};branch={};rport", host_port, branch),
            SipTransportKind::Tcp => format!("SIP/2.0/TCP {};branch={};alias", host_port, branch),
            SipTransportKind::Tls => format!("SIP/2.0/TLS {};branch={};alias", host_port, branch),
        }
    }

    /// Logical TLS server name (SNI / RFC 5922 reference identity) for certificate verification.
    fn tls_sni_host(&self) -> String {
        let srv = strip_ipv6_brackets(&self.server_ip);
        if !srv.is_empty() && srv.parse::<IpAddr>().is_err() {
            return srv.to_string();
        }
        if let Some(ref proxy) = self.outbound_proxy {
            if let Some((host, _)) = parse_proxy_host_port(proxy, self.server_port) {
                if host.parse::<IpAddr>().is_err() {
                    return host;
                }
            }
        }
        let realm = strip_ipv6_brackets(&self.realm);
        if !realm.is_empty() {
            return realm.to_string();
        }
        srv.to_string()
    }
}

#[derive(Debug, Clone)]
pub struct ActiveCall {
    pub call_id: String,
    pub remote_tag: Option<String>,
    pub local_tag: String,
    /// Dialed number (outgoing) or caller number (incoming)
    pub target_number: String,
    pub cseq: u32,
    pub rtp_session: Option<Arc<RtpSession>>,
    pub on_hold: bool,
    /// `From` header for requests we send inside this dialog (incl. our tag)
    pub local_header: String,
    /// `To` header for requests we send inside this dialog (incl. remote tag)
    pub remote_header: String,
    /// Request-URI for in-dialog requests (remote Contact)
    pub remote_target: String,
    pub is_incoming: bool,
    /// RFC 3261 §12.1.2 dialog route set built from `Record-Route` headers
    pub route_set: Vec<String>,
    /// Active local SDES-SRTP crypto attribute (preserved across re-INVITE Hold/Unhold)
    pub local_crypto: Option<SdesCryptoAttribute>,
    /// Advertised media address/port for this call's RTP socket (local or STUN-mapped)
    pub media_ip: String,
    pub media_port: u16,
}

/// Established dialog state used by the inbound dispatcher (re-INVITE, ACK, BYE)
#[derive(Clone)]
struct DialogState {
    rtp: Option<Arc<RtpSession>>,
    /// Our 2xx to an incoming INVITE (re-sent on INVITE retransmissions over UDP)
    ok_response: Option<Vec<u8>>,
    ack_received: Arc<AtomicBool>,
    /// ACK we sent for an outgoing call's 2xx (re-sent on 2xx retransmissions over UDP)
    ack_request: Option<Vec<u8>>,
    /// Active local SDES-SRTP attribute (reused for incoming re-INVITEs)
    local_crypto: Option<SdesCryptoAttribute>,
    /// Advertised media IP/port for this call
    media_ip: String,
    media_port: u16,
}

/// State of an outgoing INVITE that has not been answered yet
struct OutgoingInvite {
    cancel_requested: bool,
}

/// State of an active RFC 6665 SIP event subscription dialog (BLF or MWI)
#[derive(Clone)]
struct SubscriptionState {
    call_id: String,
    local_tag: String,
    remote_tag: Option<String>,
    expires: u32,
    last_refresh: Instant,
}

enum SubscribeOutcome {
    Subscribed {
        state: SubscriptionState,
        granted_expires: u32,
    },
    Unsubscribed,
    EventUnsupported(u16),
    Rejected(u16),
}

pub struct SipClient {
    pub config: SipConfig,
    server_addr: SocketAddr,
    transport: SipTransport,
    /// Effective signaling address used in `Contact`/`Via` (updated by STUN, `rport`/`received`, or TCP reconnect)
    advertised_addr: Arc<std::sync::RwLock<SocketAddr>>,
    reconnect_notify: Arc<Notify>,
    cseq: Arc<AtomicU32>,
    is_registered: Arc<AtomicBool>,
    /// Set after an explicit de-registration (Expires: 0) - stops the registration keeper
    deregistered: Arc<AtomicBool>,
    last_expires: Arc<AtomicU32>,
    register_call_id: String,
    register_tag: String,
    swyx_sub_call_id: String,
    swyx_sub_tag: String,
    swyx_sub_remote_tag: Arc<std::sync::RwLock<Option<String>>>,
    swyx_context: Arc<std::sync::RwLock<Option<SwyxLineContext>>>,
    /// Active RFC 4235 BLF (`Event: dialog`) subscriptions keyed by normalized extension
    blf_subscriptions: Arc<Mutex<HashMap<String, SubscriptionState>>>,
    /// Flips `false` if the server replies 405/489/501 to `SUBSCRIBE Event: dialog`
    blf_supported: Arc<AtomicBool>,
    /// Active RFC 3842 MWI (`Event: message-summary`) subscription state
    mwi_subscription: Arc<Mutex<Option<SubscriptionState>>>,
    /// Flips `false` if the server replies 405/489/501 to `SUBSCRIBE Event: message-summary`
    mwi_supported: Arc<AtomicBool>,
    event_tx: mpsc::Sender<SipEvent>,
    pending_transactions: Arc<Mutex<HashMap<String, mpsc::Sender<SipMessage>>>>,
    active_dialogs: Arc<Mutex<HashMap<String, IncomingDialogInfo>>>,
    established: Arc<Mutex<HashMap<String, DialogState>>>,
    outgoing: Arc<Mutex<HashMap<String, OutgoingInvite>>>,
    /// Call-IDs cancelled by the user before `dial_with_call_id` inserted them into `outgoing`
    /// (e.g. fast hangup while STUN/RTP binding or consultation `hold()` is still running).
    pre_cancelled: Arc<Mutex<HashMap<String, Instant>>>,
}

impl Drop for SipClient {
    fn drop(&mut self) {
        self.transport.shutdown();
    }
}

#[derive(Debug)]
pub enum SipEvent {
    IncomingCall {
        call_id: String,
        from: String,
        to: String,
        sdp: String,
    },
    CallRinging {
        call_id: String,
    },
    CallAnswered {
        call_id: String,
        sdp: String,
    },
    CallEnded {
        call_id: String,
        reason: String,
    },
    CallHoldState {
        call_id: String,
        on_hold: bool,
    },
    CallTransferred {
        call_id: String,
        target: String,
    },
    IncomingMessage {
        from: String,
        content: String,
    },
    VoicemailSummary {
        waiting: bool,
        new_messages: u32,
        old_messages: u32,
        account: Option<String>,
    },
    /// SIP registration state changed (e.g. registration lost / restored)
    RegistrationChanged {
        registered: bool,
        message: String,
    },
    /// Standard SIP BLF (`Event: dialog`, RFC 4235) colleague state update
    BlfStateChanged {
        target: String,
        state: BlfState,
        remote_caller: Option<String>,
    },
}

/// Shared state for the inbound request handlers
#[derive(Clone)]
struct DispatchCtx {
    transport: SipTransport,
    config: Arc<SipConfig>,
    advertised_addr: Arc<std::sync::RwLock<SocketAddr>>,
    swyx_context: Arc<std::sync::RwLock<Option<SwyxLineContext>>>,
    events: mpsc::Sender<SipEvent>,
    dialogs: Arc<Mutex<HashMap<String, IncomingDialogInfo>>>,
    established: Arc<Mutex<HashMap<String, DialogState>>>,
}

impl DispatchCtx {
    fn advertised(&self) -> SocketAddr {
        self.advertised_addr
            .read()
            .map(|g| *g)
            .unwrap_or_else(|_| self.transport.local_addr())
    }

    fn contact_header(&self) -> String {
        self.config.contact_header_for(self.advertised())
    }
}

fn is_guid_user(user: &str) -> bool {
    let u = user.trim();
    u.starts_with('{') || u.starts_with("%7b") || u.starts_with("%7B")
}

fn extract_uri_param(header: &str, param_name: &str) -> Option<String> {
    let uri_part = header
        .split('<')
        .nth(1)
        .and_then(|s| s.split('>').next())
        .unwrap_or(header);
    let prefix = format!("{}=", param_name.to_ascii_lowercase());
    for part in uri_part.split(';').skip(1) {
        let trimmed = part.trim();
        if trimmed.to_ascii_lowercase().starts_with(&prefix) {
            let val = trimmed[prefix.len()..].trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn extract_display_name(header: &str) -> Option<String> {
    let idx = header.find('<')?;
    let name = header[..idx].trim().trim_matches('"').trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

/// Resolves the human-facing caller SIP header from an incoming `INVITE`
/// (checking `P-Asserted-Identity` and Swyx's `;x-ippbx-ext=` URI parameter when `From` carries a GUID).
fn resolve_incoming_caller_header(msg: &SipMessage, raw_from: &str, realm: &str) -> String {
    let from_user = extract_user(raw_from).unwrap_or_default();
    let from_name = extract_display_name(raw_from);
    let realm_host = format_sip_host(realm);

    if let Some(pai) = msg
        .get_header("P-Asserted-Identity")
        .or_else(|| msg.get_header("P-Preferred-Identity"))
    {
        let pai_user = extract_user(pai).unwrap_or_default();
        if !pai_user.is_empty()
            && !is_guid_user(&pai_user)
            && (from_user.is_empty() || is_guid_user(&from_user))
        {
            let disp = extract_display_name(pai).or(from_name);
            return match disp {
                Some(n) => format!("\"{}\" <sip:{}@{}>", n.replace('"', ""), pai_user, realm_host),
                None => format!("<sip:{}@{}>", pai_user, realm_host),
            };
        }
    }

    if from_user.is_empty() || is_guid_user(&from_user) {
        if let Some(ext) = extract_uri_param(raw_from, "x-ippbx-ext") {
            return match from_name {
                Some(n) => format!("\"{}\" <sip:{}@{}>", n.replace('"', ""), ext, realm_host),
                None => format!("<sip:{}@{}>", ext, realm_host),
            };
        }
    }

    raw_from.to_string()
}

/// Resolves the human-facing called target SIP header from an incoming `INVITE`
/// (using `X-IPPBXCalledExtension` / `X-IPPBXCalledNumber` / `X-IPPBXCalledName` when `To` is our Swyx device GUID).
fn resolve_incoming_called_header(
    msg: &SipMessage,
    raw_to: &str,
    realm: &str,
    swyx: Option<&SwyxLineContext>,
) -> String {
    let realm_host = format_sip_host(realm);
    let called_ext = msg
        .get_header("X-IPPBXCalledExtension")
        .or_else(|| msg.get_header("X-IPPBXCalledNumber"))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let called_name = msg
        .get_header("X-IPPBXCalledName")
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(ext) = called_ext {
        return match called_name {
            Some(n) => format!("\"{}\" <sip:{}@{}>", n.replace('"', ""), ext, realm_host),
            None => format!("<sip:{}@{}>", ext, realm_host),
        };
    }

    let to_user = extract_user(raw_to).unwrap_or_default();
    if is_guid_user(&to_user) {
        if let Some(ctx) = swyx {
            if !ctx.own_extension.is_empty() {
                return format!("<sip:{}@{}>", ctx.own_extension, realm_host);
            }
        }
    }

    raw_to.to_string()
}

/// Builds the 200 OK (incl. SDP answer/offer, preserving SRTP if active) for a re-INVITE or UPDATE
fn in_dialog_offer_response(ctx: &DispatchCtx, msg: &SipMessage, dlg: &DialogState) -> SipMessage {
    let mut resp = response_for(msg, 200, "OK");
    resp.set_header("Contact", &ctx.contact_header());
    resp.set_header("Allow", ALLOW_METHODS);
    resp.set_header("Supported", SUPPORTED_FEATURES);
    if let Some(rr) = msg.get_header("Record-Route") {
        resp.set_header("Record-Route", rr);
    }
    let media_ip = if !dlg.media_ip.is_empty() {
        dlg.media_ip.clone()
    } else {
        ctx.advertised().ip().to_string()
    };
    let local_port = if dlg.media_port > 0 {
        dlg.media_port
    } else {
        dlg.rtp.as_ref().map(|r| r.local_port).unwrap_or(0)
    };
    let body = String::from_utf8_lossy(&msg.body).to_string();
    if body.contains("m=audio") {
        let offer = match dlg.rtp.as_ref() {
            Some(rtp) => apply_remote_sdp(rtp, &body),
            None => SdpSession::parse_answer(&body).ok(),
        };
        if let Some(offer) = offer {
            let dir = MediaDirection::answer_for(offer.direction);
            let answer_crypto = if offer.is_srtp {
                if let Some(ref existing) = dlg.local_crypto {
                    Some(existing.clone())
                } else {
                    pick_preferred_crypto(&offer.crypto_attrs)
                        .map(|peer| SdesCryptoAttribute::generate(peer.tag, peer.suite))
                }
            } else {
                None
            };
            resp.body = SdpSession::build_answer_for_codec_with_crypto(
                &media_ip,
                local_port,
                offer.selected_codec,
                offer.dtmf_payload_type,
                offer.dtmf_clock_rate,
                dir,
                answer_crypto.as_ref(),
            )
            .into_bytes();
            resp.set_header("Content-Type", "application/sdp");
        }
    } else if msg.method() == Some("INVITE") {
        let crypto_slice = dlg.local_crypto.as_ref().map(std::slice::from_ref);
        resp.body = SdpSession::build_offer_with_crypto(
            &media_ip,
            local_port,
            MediaDirection::SendRecv,
            crypto_slice,
        )
        .into_bytes();
        resp.set_header("Content-Type", "application/sdp");
    }
    resp
}

async fn handle_incoming_invite(ctx: &DispatchCtx, msg: &SipMessage, src: SocketAddr) {
    let call_id = msg.get_header("Call-ID").unwrap_or("").to_string();
    if call_id.is_empty() {
        return;
    }

    // 1. re-INVITE within an existing dialog (e.g. media renegotiation or remote hold)
    if msg.to_tag().is_some() {
        let dlg = ctx.established.lock().await.get(&call_id).cloned();
        let resp = match dlg {
            Some(d) => {
                info!("Received re-INVITE for call {}", call_id);
                in_dialog_offer_response(ctx, msg, &d)
            }
            None => response_for(msg, 481, "Call/Transaction Does Not Exist"),
        };
        let _ = ctx.transport.send_to(&resp.serialize(), src).await;
        return;
    }

    // 2. Retransmission of a still-ringing INVITE -> re-send 180 without emitting a new event
    if let Some(ringing) = ctx.dialogs.lock().await.get(&call_id).map(|d| d.ringing.clone()) {
        debug!("INVITE retransmission for ringing call {}", call_id);
        let _ = ctx.transport.send_to(&ringing, src).await;
        return;
    }

    // 3. Retransmission after answering (our 200 OK was lost)
    if let Some(dlg) = ctx.established.lock().await.get(&call_id).cloned() {
        if let Some(ok) = dlg.ok_response {
            let _ = ctx.transport.send_to(&ok, src).await;
        }
        return;
    }

    // 4. New incoming call
    let from = msg.get_header("From").unwrap_or("").to_string();
    let to = msg.get_header("To").unwrap_or("").to_string();
    let via = msg.get_header("Via").unwrap_or("").to_string();
    let cseq = msg.get_header("CSeq").unwrap_or("1 INVITE").to_string();
    let sdp = String::from_utf8_lossy(&msg.body).to_string();
    let record_route = msg.get_header("Record-Route").map(|s| s.to_string());
    let contact = msg.contact_uri();

    let swyx_snapshot = ctx.swyx_context.read().ok().and_then(|g| g.clone());
    let event_from = resolve_incoming_caller_header(msg, &from, &ctx.config.realm);
    let event_to =
        resolve_incoming_called_header(msg, &to, &ctx.config.realm, swyx_snapshot.as_ref());

    info!(
        "Incoming SIP INVITE for call {} from {} (resolved caller: {}, target: {})",
        call_id, from, event_from, event_to
    );

    let local_tag = new_tag();
    let mut ringing = response_for(msg, 180, "Ringing");
    ringing.set_header("To", &add_tag(&to, &local_tag));
    ringing.set_header("Contact", &ctx.contact_header());
    ringing.set_header("Allow", ALLOW_METHODS);
    ringing.set_header("User-Agent", &ctx.config.user_agent());
    if let Some(ref rr) = record_route {
        ringing.set_header("Record-Route", rr);
    }
    let ringing_raw = ringing.serialize();
    let _ = ctx.transport.send_to(&ringing_raw, src).await;

    ctx.dialogs.lock().await.insert(
        call_id.clone(),
        IncomingDialogInfo {
            call_id: call_id.clone(),
            from,
            to,
            caller_display: event_from.clone(),
            via,
            cseq,
            sdp: sdp.clone(),
            source_addr: src,
            local_tag,
            record_route,
            contact,
            ringing: ringing_raw,
        },
    );

    let _ = ctx
        .events
        .send(SipEvent::IncomingCall {
            call_id,
            from: event_from,
            to: event_to,
            sdp,
        })
        .await;
}

async fn handle_incoming_ack(ctx: &DispatchCtx, msg: &SipMessage) {
    let call_id = msg.get_header("Call-ID").unwrap_or("").to_string();
    let dlg = ctx.established.lock().await.get(&call_id).cloned();
    if let Some(d) = dlg {
        d.ack_received.store(true, Ordering::SeqCst);
        // Delayed-Offer: SDP-Antwort kommt im ACK
        let body = String::from_utf8_lossy(&msg.body).to_string();
        if body.contains("m=audio") {
            if let Some(ref rtp) = d.rtp {
                if let Some(sdp) = apply_remote_sdp(rtp, &body) {
                    if let (Some(ref local_c), Some(peer_c)) =
                        (&d.local_crypto, pick_preferred_crypto(&sdp.crypto_attrs))
                    {
                        if local_c.suite == peer_c.suite {
                            rtp.set_srtp(
                                SrtpContext::from_crypto(local_c),
                                SrtpContext::from_crypto(peer_c),
                            );
                        }
                    }
                }
            }
        }
        debug!("ACK received for call {}", call_id);
    }
}

async fn handle_incoming_bye(ctx: &DispatchCtx, msg: &SipMessage, src: SocketAddr) {
    let call_id = msg.get_header("Call-ID").unwrap_or("").to_string();
    info!("Incoming SIP BYE for call {}", call_id);

    let ok = response_for(msg, 200, "OK");
    let _ = ctx.transport.send_to(&ok.serialize(), src).await;

    if let Some(d) = ctx.established.lock().await.remove(&call_id) {
        d.ack_received.store(true, Ordering::SeqCst);
        if let Some(rtp) = d.rtp {
            rtp.stop();
        }
    }
    ctx.dialogs.lock().await.remove(&call_id);

    let _ = ctx
        .events
        .send(SipEvent::CallEnded {
            call_id,
            reason: "Remote party hung up".to_string(),
        })
        .await;
}

/// Returns `true` if a SIP `Reason` header (RFC 3326, possibly comma-joined from multiple
/// `Reason` headers) indicates that the call was answered elsewhere (e.g. group pickup).
pub(crate) fn is_answered_elsewhere_reason(reason_hdr: &str) -> bool {
    for entry in reason_hdr.split(',') {
        let lower = entry.trim().to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        let params: Vec<String> = lower
            .split(';')
            .map(|p| p.chars().filter(|c| !c.is_whitespace()).collect::<String>())
            .filter(|p| !p.is_empty())
            .collect();
        let protocol = params.first().map(|s| s.as_str()).unwrap_or("");
        if params.iter().any(|p| p == "cause=200")
            || (protocol == "q.850" && params.iter().any(|p| p == "cause=26"))
            || lower.contains("elsewhere")
            || lower.contains("non-selected user")
            || lower.contains("answered by")
            || lower.contains("picked up")
            || lower.contains("anderweitig")
        {
            return true;
        }
    }
    false
}

async fn handle_incoming_cancel(ctx: &DispatchCtx, msg: &SipMessage, src: SocketAddr) {
    let call_id = msg.get_header("Call-ID").unwrap_or("").to_string();
    let reason_hdr = msg.get_header("Reason").unwrap_or("");
    let elsewhere = is_answered_elsewhere_reason(reason_hdr);
    info!(
        "Incoming SIP CANCEL for call {} (Reason={:?}, answered_elsewhere={})",
        call_id,
        msg.get_header("Reason"),
        elsewhere
    );

    let ok = response_for(msg, 200, "OK");
    let _ = ctx.transport.send_to(&ok.serialize(), src).await;

    let Some(info) = ctx.dialogs.lock().await.remove(&call_id) else {
        return;
    };

    let mut term = SipMessage::new_response(487, "Request Terminated");
    term.set_header("Via", &info.via);
    term.set_header("From", &info.from);
    term.set_header("To", &add_tag(&info.to, &info.local_tag));
    term.set_header("Call-ID", &call_id);
    term.set_header("CSeq", &info.cseq);
    let _ = ctx.transport.send_to(&term.serialize(), info.source_addr).await;

    let _ = ctx
        .events
        .send(SipEvent::CallEnded {
            call_id,
            reason: if elsewhere {
                "Answered elsewhere".to_string()
            } else {
                "Caller cancelled call".to_string()
            },
        })
        .await;
}

async fn handle_incoming_update(ctx: &DispatchCtx, msg: &SipMessage, src: SocketAddr) {
    let call_id = msg.get_header("Call-ID").unwrap_or("").to_string();
    let dlg = ctx.established.lock().await.get(&call_id).cloned();
    let resp = match dlg {
        Some(d) => in_dialog_offer_response(ctx, msg, &d),
        None => response_for(msg, 200, "OK"),
    };
    let _ = ctx.transport.send_to(&resp.serialize(), src).await;
}

impl SipClient {
    pub async fn new(config: SipConfig) -> Result<(Self, mpsc::Receiver<SipEvent>)> {
        // Resolve destination socket address (outbound_proxy takes precedence over server_ip)
        let (connect_host, connect_port) = match config.outbound_proxy.as_deref() {
            Some(proxy) if !proxy.trim().is_empty() => {
                parse_proxy_host_port(proxy, config.server_port)
                    .unwrap_or_else(|| (config.server_ip.clone(), config.server_port))
            }
            _ => (config.server_ip.clone(), config.server_port),
        };

        let server_addr: SocketAddr = resolve_socket_addr(&connect_host, connect_port)
            .await
            .map_err(|e| {
                anyhow!(
                    "Could not resolve SIP server address {}:{} ({})",
                    connect_host,
                    connect_port,
                    e
                )
            })?;

        // Choose a matching IP family bind address for UDP sockets
        let bind_ip: IpAddr = match strip_ipv6_brackets(&config.local_ip).parse::<IpAddr>() {
            Ok(ip) if ip.is_ipv6() == server_addr.is_ipv6() => ip,
            _ => {
                if server_addr.is_ipv6() {
                    IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
                } else {
                    IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
                }
            }
        };
        let bind_addr = SocketAddr::new(bind_ip, config.local_port);
        let tls_sni = config.tls_sni_host();

        let (transport, mut transport_rx, stun_mapped) = SipTransport::connect(
            config.transport,
            bind_addr,
            server_addr,
            &tls_sni,
            config.tls_allow_invalid_certs,
            config.stun_server.as_deref(),
        )
        .await?;

        let actual_local = transport.local_addr();
        let initial_advertised = match stun_mapped {
            Some(mapped) => mapped,
            None => {
                if actual_local.ip().is_unspecified() {
                    let detected_ip = strip_ipv6_brackets(&config.local_ip)
                        .parse::<IpAddr>()
                        .ok()
                        .filter(|ip| ip.is_ipv6() == server_addr.is_ipv6() && !ip.is_unspecified())
                        .unwrap_or(actual_local.ip());
                    SocketAddr::new(detected_ip, actual_local.port())
                } else {
                    actual_local
                }
            }
        };

        let advertised_addr = Arc::new(std::sync::RwLock::new(initial_advertised));
        let reconnect_notify = Arc::new(Notify::new());

        let (event_tx, event_rx) = mpsc::channel(64);
        let pending_transactions: Arc<Mutex<HashMap<String, mpsc::Sender<SipMessage>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let active_dialogs: Arc<Mutex<HashMap<String, IncomingDialogInfo>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let established: Arc<Mutex<HashMap<String, DialogState>>> =
            Arc::new(Mutex::new(HashMap::new()));

        let cseq = Arc::new(AtomicU32::new(1));
        let swyx_context: Arc<std::sync::RwLock<Option<SwyxLineContext>>> =
            Arc::new(std::sync::RwLock::new(None));

        let ctx = DispatchCtx {
            transport: transport.clone(),
            config: Arc::new(config.clone()),
            advertised_addr: advertised_addr.clone(),
            swyx_context: swyx_context.clone(),
            events: event_tx.clone(),
            dialogs: active_dialogs.clone(),
            established: established.clone(),
        };

        // Spawn central SIP Inbound Dispatcher and Transaction Router
        let rx_transport = transport.clone();
        let rx_pending = pending_transactions.clone();
        let rx_events = event_tx.clone();
        let rx_config = ctx.config.clone();
        let rx_cseq = cseq.clone();
        let rx_server_addr = server_addr;
        let rx_established = established.clone();
        let rx_advertised = advertised_addr.clone();
        let rx_reconnect_notify = reconnect_notify.clone();

        tokio::spawn(async move {
            while let Some(ev) = transport_rx.recv().await {
                match ev {
                    TransportEvent::Reconnected { local_addr } => {
                        if let Ok(mut g) = rx_advertised.write() {
                            *g = local_addr;
                        }
                        rx_reconnect_notify.notify_one();
                        continue;
                    }
                    TransportEvent::Message { raw, src } => {
                        if raw.iter().all(|b| *b == b'\r' || *b == b'\n') {
                            continue;
                        }
                        let msg = match SipMessage::parse(&raw) {
                            Ok(m) => m,
                            Err(e) => {
                                debug!("Failed to parse incoming SIP message from {}: {}", src, e);
                                continue;
                            }
                        };
                        if msg.method() != Some("OPTIONS") {
                            debug!("Received SIP from {}:\n{}", src, String::from_utf8_lossy(&raw));
                        }

                        // Case 1: Incoming SIP Request
                        if let Some(method) = msg.method().map(|m| m.to_string()) {
                            match method.as_str() {
                                "INVITE" => handle_incoming_invite(&ctx, &msg, src).await,
                                "ACK" => handle_incoming_ack(&ctx, &msg).await,
                                "BYE" => handle_incoming_bye(&ctx, &msg, src).await,
                                "CANCEL" => handle_incoming_cancel(&ctx, &msg, src).await,
                                "UPDATE" => handle_incoming_update(&ctx, &msg, src).await,
                                "INFO" | "PRACK" => {
                                    let ok = response_for(&msg, 200, "OK");
                                    let _ = rx_transport.send_to(&ok.serialize(), src).await;
                                }
                                "OPTIONS" => {
                                    debug!("Replying 200 OK to OPTIONS ping from {}", src);
                                    let mut ok = response_for(&msg, 200, "OK");
                                    ok.set_header("Allow", ALLOW_METHODS);
                                    ok.set_header("Accept", "application/sdp");
                                    ok.set_header("Supported", SUPPORTED_FEATURES);
                                    let _ = rx_transport.send_to(&ok.serialize(), src).await;
                                }
                                "MESSAGE" => {
                                    let call_id = msg.get_header("Call-ID").unwrap_or("").to_string();
                                    let from = msg.get_header("From").unwrap_or("").to_string();
                                    let to = msg.get_header("To").unwrap_or("").to_string();
                                    let via = msg.get_header("Via").unwrap_or("").to_string();
                                    let cseq = msg.get_header("CSeq").unwrap_or("1 MESSAGE").to_string();
                                    let body_text = String::from_utf8_lossy(&msg.body).to_string();

                                    info!("Incoming SIP MESSAGE from {}: {}", from, body_text);

                                    let mut ok = SipMessage::new_response(200, "OK");
                                    if !via.is_empty() {
                                        ok.set_header("Via", &via);
                                    }
                                    if !from.is_empty() {
                                        ok.set_header("From", &from);
                                    }
                                    if !to.is_empty() {
                                        let to_with_tag = if to.contains(";tag=") {
                                            to.clone()
                                        } else {
                                            format!("{};tag={:x}", to, rand::random::<u32>())
                                        };
                                        ok.set_header("To", &to_with_tag);
                                    }
                                    ok.set_header("Call-ID", &call_id);
                                    ok.set_header("CSeq", &cseq);
                                    if let Some(orig_uid) = msg.get_header("X-IPPBXOrigUserID") {
                                        ok.set_header("X-IPPBXOrigUserID", orig_uid);
                                    }
                                    if let Some(orig_sid) = msg.get_header("X-IPPBXOrigSessionID") {
                                        ok.set_header("X-IPPBXOrigSessionID", orig_sid);
                                    }
                                    let _ = rx_transport.send_to(&ok.serialize(), src).await;

                                    let content_type = msg
                                        .get_header("Content-Type")
                                        .or_else(|| msg.get_header("c"))
                                        .unwrap_or("")
                                        .to_string();

                                    if super::ippbx_im::is_ippbx_im_content_type(&content_type) {
                                        use super::ippbx_im::IpPbxIm;
                                        let Some(im) = IpPbxIm::parse(&body_text) else {
                                            debug!("Unparsable IpPbxIM payload from {}", from);
                                            continue;
                                        };

                                        if im.dir == super::ippbx_im::DIR_REQUEST {
                                            let peer_uri = from
                                                .split('<')
                                                .nth(1)
                                                .and_then(|s| s.split('>').next())
                                                .map(|s| s.trim().to_string())
                                                .filter(|s| !s.is_empty())
                                                .or_else(|| {
                                                    let part = from.split(';').next().unwrap_or("").trim();
                                                    if part.starts_with("sip:") || part.starts_with("sips:") {
                                                        Some(part.to_string())
                                                    } else {
                                                        None
                                                    }
                                                })
                                                .unwrap_or_else(|| {
                                                    format!(
                                                        "sip:{}@{}",
                                                        rx_config.username,
                                                        format_sip_host(&rx_config.realm)
                                                    )
                                                });
                                            if !peer_uri.is_empty() {
                                                let ack_body = im.response_ok().to_xml();
                                                let mut ack_headers = Vec::new();
                                                ack_headers.push(("X-IPPBXDestIP".into(), "0.0.0.0:0".into()));
                                                ack_headers.push(("X-IPPBXOrigIP".into(), "0.0.0.0:0".into()));

                                                if let Some(v) = msg
                                                    .get_header("X-IPPBXDestUserID")
                                                    .or_else(|| msg.get_header("X-IPPBXCTIDestUserID"))
                                                {
                                                    ack_headers.push(("X-IPPBXOrigUserID".into(), v.to_string()));
                                                }
                                                if let Some(v) = msg
                                                    .get_header("X-IPPBXOrigUserID")
                                                    .or_else(|| msg.get_header("X-IPPBXCTIOrigUserID"))
                                                {
                                                    ack_headers.push(("X-IPPBXDestUserID".into(), v.to_string()));
                                                }

                                                let orig_site_for_ack = msg
                                                    .get_header("X-IPPBXDestSiteID")
                                                    .or_else(|| msg.get_header("X-IPPBXCTIDestSiteID"))
                                                    .map(|s| s.trim())
                                                    .filter(|s| !s.is_empty() && *s != "0")
                                                    .unwrap_or("1");
                                                let dest_site_for_ack = msg
                                                    .get_header("X-IPPBXOrigSiteID")
                                                    .or_else(|| msg.get_header("X-IPPBXCTIOrigSiteID"))
                                                    .map(|s| s.trim())
                                                    .filter(|s| !s.is_empty() && *s != "0")
                                                    .unwrap_or("1");
                                                ack_headers.push((
                                                    "X-IPPBXOrigSiteID".into(),
                                                    orig_site_for_ack.to_string(),
                                                ));
                                                ack_headers.push((
                                                    "X-IPPBXDestSiteID".into(),
                                                    dest_site_for_ack.to_string(),
                                                ));

                                                if let Some(v) = msg.get_header("X-IPPBXDestSiteGUID") {
                                                    ack_headers.push(("X-IPPBXOrigSiteGUID".into(), v.to_string()));
                                                }
                                                if let Some(v) = msg.get_header("X-IPPBXOrigSiteGUID") {
                                                    ack_headers.push(("X-IPPBXDestSiteGUID".into(), v.to_string()));
                                                }
                                                if let Some(v) = msg.get_header("X-IPPBXDestSessionID") {
                                                    ack_headers.push(("X-IPPBXOrigSessionID".into(), v.to_string()));
                                                }
                                                if let Some(v) = msg.get_header("X-IPPBXOrigSessionID") {
                                                    ack_headers.push(("X-IPPBXDestSessionID".into(), v.to_string()));
                                                }

                                                let tp_ack = rx_transport.clone();
                                                let srv_ack = rx_server_addr;
                                                let cfg_ack = rx_config.clone();
                                                let adv_ack = ctx.advertised();
                                                let cseq_ack = rx_cseq.clone();
                                                let pending_ack = rx_pending.clone();
                                                let peer_uri_log = peer_uri.clone();
                                                let own_display_name = ctx
                                                    .swyx_context
                                                    .read()
                                                    .ok()
                                                    .and_then(|g| g.as_ref().and_then(|c| c.display_name.clone()));
                                                tokio::spawn(async move {
                                                    if let Err(e) = do_send_message_with_auth(
                                                        &tp_ack,
                                                        srv_ack,
                                                        adv_ack,
                                                        &cfg_ack,
                                                        &cseq_ack,
                                                        &pending_ack,
                                                        &peer_uri,
                                                        own_display_name.as_deref(),
                                                        super::ippbx_im::CONTENT_TYPE,
                                                        ack_body.into_bytes(),
                                                        &ack_headers,
                                                    )
                                                    .await
                                                    {
                                                        debug!(
                                                            "Failed to send authenticated IpPbxIM ResponseOK to {}: {}",
                                                            peer_uri_log, e
                                                        );
                                                    } else {
                                                        debug!("Sent authenticated IpPbxIM ResponseOK to {}", peer_uri_log);
                                                    }
                                                });
                                            }
                                        }

                                        if !im.is_incoming_text() {
                                            debug!(
                                                "IpPbxIM control message from {} (type={}, dir={}, id={})",
                                                from, im.msg_type, im.dir, im.id
                                            );
                                            continue;
                                        }

                                        let effective_from = if let Some(orig_uid) = msg
                                            .get_header("X-IPPBXOrigUserID")
                                            .or_else(|| msg.get_header("X-IPPBXCTIOrigUserID"))
                                            .map(|s| s.trim())
                                            .filter(|s| !s.is_empty() && *s != "0")
                                        {
                                            let has_display_name = from
                                                .find('<')
                                                .map(|idx| {
                                                    !from[..idx].trim().trim_matches('"').trim().is_empty()
                                                })
                                                .unwrap_or(false);
                                            let uri_with_user = if !from.contains('@') && from.contains("sip:") {
                                                from.replacen("sip:", &format!("sip:swyx-{}@", orig_uid), 1)
                                            } else if let (Some(sip_idx), Some(at_idx)) =
                                                (from.find("sip:"), from.find('@'))
                                            {
                                                let user_part = &from[sip_idx + 4..at_idx];
                                                if user_part.is_empty()
                                                    || user_part.starts_with("%7b")
                                                    || user_part.starts_with("%7B")
                                                    || user_part.starts_with('{')
                                                {
                                                    format!(
                                                        "{}sip:swyx-{}{}",
                                                        &from[..sip_idx],
                                                        orig_uid,
                                                        &from[at_idx..]
                                                    )
                                                } else {
                                                    from.clone()
                                                }
                                            } else {
                                                from.clone()
                                            };
                                            if !has_display_name {
                                                if uri_with_user.contains('<') {
                                                    format!("\"swyx-{}\" {}", orig_uid, uri_with_user)
                                                } else {
                                                    format!("\"swyx-{}\" <{}>", orig_uid, uri_with_user)
                                                }
                                            } else {
                                                uri_with_user
                                            }
                                        } else {
                                            from
                                        };

                                        let _ = rx_events
                                            .send(SipEvent::IncomingMessage {
                                                from: effective_from,
                                                content: im.text.unwrap_or_default(),
                                            })
                                            .await;
                                        continue;
                                    }

                                    if is_non_chat_sip_message(&content_type, &body_text) {
                                        debug!(
                                            "Ignoring non-chat SIP control MESSAGE from {} (content-type='{}')",
                                            from, content_type
                                        );
                                        continue;
                                    }

                                    let _ = rx_events
                                        .send(SipEvent::IncomingMessage {
                                            from,
                                            content: body_text,
                                        })
                                        .await;
                                }
                                "NOTIFY" => {
                                    let mut ok = SipMessage::new_response(200, "OK");
                                    for h in ["Via", "From", "To", "Call-ID", "CSeq"] {
                                        if let Some(v) = msg.get_header(h) {
                                            ok.set_header(h, v);
                                        }
                                    }
                                    ok.set_header("Contact", &ctx.contact_header());
                                    ok.set_header("Allow", ALLOW_METHODS);
                                    ok.set_header("User-Agent", &rx_config.user_agent());
                                    if let Some(ev) = msg.get_header("Event") {
                                        ok.set_header("Event", ev);
                                    }
                                    let _ = rx_transport.send_to(&ok.serialize(), src).await;

                                    let body_str = String::from_utf8_lossy(&msg.body);
                                    let event_hdr = msg.get_header("Event").unwrap_or("");
                                    let ctype = msg.get_header("Content-Type").unwrap_or("");

                                    if event_hdr.contains("message-summary")
                                        || ctype.contains("simple-message-summary")
                                        || body_str.contains("Messages-Waiting:")
                                    {
                                        let (waiting, new_messages, old_messages, account) =
                                            parse_mwi_summary(&body_str);
                                        info!(
                                            "Received SIP MWI Voicemail NOTIFY: waiting={}, new={}, old={}",
                                            waiting, new_messages, old_messages
                                        );
                                        let _ = rx_events
                                            .send(SipEvent::VoicemailSummary {
                                                waiting,
                                                new_messages,
                                                old_messages,
                                                account,
                                            })
                                            .await;
                                    } else if event_hdr.to_ascii_lowercase().starts_with("dialog")
                                        || ctype.to_ascii_lowercase().contains("dialog-info+xml")
                                        || body_str.contains("dialog-info")
                                    {
                                        if let Some(info) = super::blf::parse_dialog_info(&body_str) {
                                            let target = info
                                                .entity_user
                                                .or_else(|| {
                                                    msg.get_header("From").and_then(extract_user)
                                                })
                                                .unwrap_or_default();
                                            if !target.is_empty() {
                                                debug!(
                                                    "Received SIP BLF NOTIFY for {}: {:?} (remote={:?})",
                                                    target, info.state, info.remote_caller
                                                );
                                                let _ = rx_events
                                                    .send(SipEvent::BlfStateChanged {
                                                        target,
                                                        state: info.state,
                                                        remote_caller: info.remote_caller,
                                                    })
                                                    .await;
                                            }
                                        }
                                    }
                                }
                                _ => {
                                    debug!("Unhandled SIP request: {}", method);
                                    let resp = response_for(&msg, 501, "Not Implemented");
                                    let _ = rx_transport.send_to(&resp.serialize(), src).await;
                                }
                            }
                        } else if let Some(code) = msg.status_code() {
                            // Case 2: Incoming SIP Response -> learn NAT `received`/`rport` (RFC 3581) on UDP
                            if !rx_transport.is_reliable() {
                                if let Some(via) = msg.get_header("Via") {
                                    let (rec_ip, rport) = parse_via_nat_address(via);
                                    if rec_ip.is_some() || rport.is_some() {
                                        if let Ok(mut cur) = rx_advertised.write() {
                                            let new_ip = rec_ip.unwrap_or(cur.ip());
                                            let new_port = rport.unwrap_or(cur.port());
                                            let updated = SocketAddr::new(new_ip, new_port);
                                            if updated != *cur {
                                                info!(
                                                    "NAT detected via SIP Via rport/received: {} -> {}",
                                                    *cur, updated
                                                );
                                                *cur = updated;
                                            }
                                        }
                                    }
                                }
                            }

                            let Some(cid) = msg.get_header("Call-ID").map(|s| s.to_string()) else {
                                continue;
                            };
                            let routed = {
                                let pending = rx_pending.lock().await;
                                match pending.get(&cid) {
                                    Some(tx) => {
                                        let _ = tx.try_send(msg.clone());
                                        true
                                    }
                                    None => false,
                                }
                            };
                            if !routed {
                                let is_invite =
                                    msg.cseq().map(|(_, m)| m == "INVITE").unwrap_or(false);
                                if is_invite && (200..300).contains(&code) {
                                    let ack = rx_established
                                        .lock()
                                        .await
                                        .get(&cid)
                                        .and_then(|d| d.ack_request.clone());
                                    if let Some(ack) = ack {
                                        debug!("Re-sending ACK for retransmitted 2xx ({})", cid);
                                        let _ = rx_transport.send_to(&ack, rx_server_addr).await;
                                    }
                                } else {
                                    debug!("Unsolicited or expired SIP response for Call-ID: {}", cid);
                                }
                            }
                        }
                    }
                }
            }
        });

        let client = Self {
            config,
            server_addr,
            transport,
            advertised_addr,
            reconnect_notify,
            cseq,
            is_registered: Arc::new(AtomicBool::new(false)),
            deregistered: Arc::new(AtomicBool::new(false)),
            last_expires: Arc::new(AtomicU32::new(0)),
            register_call_id: format!("reg-{}", Uuid::new_v4().simple()),
            register_tag: new_tag(),
            swyx_sub_call_id: format!("swyxsub-{}", Uuid::new_v4().simple()),
            swyx_sub_tag: new_tag(),
            swyx_sub_remote_tag: Arc::new(std::sync::RwLock::new(None)),
            swyx_context,
            blf_subscriptions: Arc::new(Mutex::new(HashMap::new())),
            blf_supported: Arc::new(AtomicBool::new(true)),
            mwi_subscription: Arc::new(Mutex::new(None)),
            mwi_supported: Arc::new(AtomicBool::new(true)),
            event_tx,
            pending_transactions,
            active_dialogs,
            established,
            outgoing: Arc::new(Mutex::new(HashMap::new())),
            pre_cancelled: Arc::new(Mutex::new(HashMap::new())),
        };

        Ok((client, event_rx))
    }

    /// Returns the effective advertised signaling socket address (reflecting STUN, `rport`/`received`, or TCP local port).
    pub fn advertised_addr(&self) -> SocketAddr {
        self.advertised_addr
            .read()
            .map(|g| *g)
            .unwrap_or_else(|_| self.transport.local_addr())
    }

    fn contact_header(&self) -> String {
        self.config.contact_header_for(self.advertised_addr())
    }

    fn via_header(&self, branch: &str) -> String {
        self.config.via_for(self.advertised_addr(), branch)
    }

    /// Binds an RTP session matching the SIP server's IP family (IPv4 or IPv6) and optionally
    /// discovers its external NAT address/port via STUN if `config.stun_server` is configured.
    async fn bind_rtp_and_media_addr(&self) -> Result<(Arc<RtpSession>, String, u16)> {
        let is_v6 = self.server_addr.is_ipv6();
        let rtp = Arc::new(RtpSession::bind_for_ip(is_v6).await?);

        if let Some(ref stun) = self.config.stun_server {
            if !stun.trim().is_empty() {
                if let Some(mapped) = rtp
                    .discover_public_addr(stun, Duration::from_millis(1200))
                    .await
                {
                    return Ok((rtp, mapped.ip().to_string(), mapped.port()));
                }
            }
        }

        let adv_ip = self.advertised_addr().ip();
        let media_ip = if adv_ip.is_unspecified() {
            strip_ipv6_brackets(&self.config.local_ip).to_string()
        } else {
            adv_ip.to_string()
        };
        let media_port = rtp.local_port;
        Ok((rtp, media_ip, media_port))
    }

    /// Configures SwyxWare line metadata (`own_extension`, `display_name`, `user_id`, `site_id`)
    /// so outgoing/incoming `INVITE`s and `REGISTER` follow SwyxWare SIP signaling.
    pub fn set_swyx_context(&self, ctx: SwyxLineContext) {
        if let Ok(mut guard) = self.swyx_context.write() {
            *guard = Some(ctx);
        }
    }

    /// Returns the currently configured SwyxWare line metadata, if any.
    pub fn swyx_context(&self) -> Option<SwyxLineContext> {
        self.swyx_context.read().ok().and_then(|g| g.clone())
    }

    fn next_cseq(&self) -> u32 {
        self.cseq.fetch_add(1, Ordering::SeqCst)
    }

    fn server_addr(&self) -> SocketAddr {
        self.server_addr
    }

    /// Returns true if the last SIP REGISTER succeeded
    pub fn is_registered(&self) -> bool {
        self.is_registered.load(Ordering::SeqCst)
    }

    /// Returns true if an incoming call with this Call-ID is currently ringing
    pub async fn has_pending_incoming(&self, call_id: &str) -> bool {
        self.active_dialogs.lock().await.contains_key(call_id)
    }

    /// Registers a response channel for a pending transaction (matched by Call-ID)
    pub async fn register_transaction(&self, call_id: &str) -> mpsc::Receiver<SipMessage> {
        let (tx, rx) = mpsc::channel(32);
        let mut pending = self.pending_transactions.lock().await;
        pending.insert(call_id.to_string(), tx);
        rx
    }

    /// Unregisters a response channel for a completed transaction
    pub async fn unregister_transaction(&self, call_id: &str) {
        let mut pending = self.pending_transactions.lock().await;
        pending.remove(call_id);
    }

    /// Sends a SIP message to the server
    pub async fn send_message(&self, msg: &SipMessage) -> Result<()> {
        let raw = msg.serialize();
        debug!(
            "Sending SIP message to {} ({:?}):\n{}",
            self.server_addr(),
            self.transport.kind(),
            String::from_utf8_lossy(&raw)
        );
        self.transport.send_to(&raw, self.server_addr()).await?;
        Ok(())
    }

    /// Sends a request and waits for its final response (retransmitting over UDP only,
    /// per RFC 3261 §17.1.2.2). Responses of other transactions on the same Call-ID are skipped.
    async fn send_and_wait_final(
        &self,
        req: &SipMessage,
        rx: &mut mpsc::Receiver<SipMessage>,
        method: &str,
        cseq: u32,
        total: Duration,
    ) -> Result<SipMessage> {
        let raw = req.serialize();
        debug!("Sending SIP {}:\n{}", method, String::from_utf8_lossy(&raw));
        self.transport.send_to(&raw, self.server_addr()).await?;

        let reliable = self.transport.is_reliable();
        let deadline = Instant::now() + total;
        let mut interval = T1;
        let mut next_retx = Instant::now() + interval;
        let mut got_provisional = false;

        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(anyhow!("Timeout: no response from SIP server to {}", method));
            }
            let wake = if got_provisional || reliable {
                deadline
            } else {
                next_retx.min(deadline)
            };
            match tokio::time::timeout_at(wake, rx.recv()).await {
                Ok(Some(m)) => {
                    if !matches_cseq(&m, cseq, method) {
                        continue;
                    }
                    if m.status_code().unwrap_or(0) >= 200 {
                        return Ok(m);
                    }
                    got_provisional = true;
                }
                Ok(None) => return Err(anyhow!("SIP transaction channel closed")),
                Err(_) => {
                    if !reliable && !got_provisional && Instant::now() < deadline {
                        self.transport.send_to(&raw, self.server_addr()).await?;
                        interval = (interval * 2).min(T2);
                        next_retx = Instant::now() + interval;
                    }
                }
            }
        }
    }

    /// Registers this client with PBX via SIP Digest Authentication
    pub async fn register(&self, expires: u32) -> Result<()> {
        self.register_with_expiry(expires).await.map(|_| ())
    }

    /// Registers this client and returns the lifetime (seconds) granted by the registrar.
    /// Emits [`SipEvent::RegistrationChanged`] whenever the registration state flips.
    pub async fn register_with_expiry(&self, expires: u32) -> Result<u32> {
        self.deregistered.store(expires == 0, Ordering::SeqCst);
        let res = self.do_register(expires).await;
        let now_registered = res.is_ok() && expires > 0;
        if let Ok(granted) = res {
            self.last_expires.store(granted, Ordering::SeqCst);
        }
        let was = self.is_registered.swap(now_registered, Ordering::SeqCst);
        if was != now_registered {
            let message = match &res {
                Ok(_) if now_registered => "SIP registration succeeded".to_string(),
                Ok(_) => "SIP registration removed".to_string(),
                Err(e) => format!("SIP registration failed: {}", e),
            };
            let _ = self.event_tx.try_send(SipEvent::RegistrationChanged {
                registered: now_registered,
                message,
            });
        }
        res
    }

    async fn do_register(&self, mut expires: u32) -> Result<u32> {
        info!(
            "Registering SIP client {} to realm {} via {:?} (Expires {})",
            self.config.username, self.config.realm, self.config.transport, expires
        );

        let call_id = self.register_call_id.clone();
        let aor = self.config.local_aor();
        let to = format!("<{}>", aor);
        let from = format!("<{}>;tag={}", aor, self.register_tag);
        let uri = if self.swyx_context().is_some() {
            format!("sip:{}", format_host_port(&self.config.server_ip, self.config.server_port))
        } else {
            format!("sip:{}", format_sip_host(&self.config.realm))
        };
        let user_agent = self.config.user_agent();

        let mut rx = self.register_transaction(&call_id).await;
        let mut auth: Option<(String, String)> = None;

        let result: Result<u32> = async {
            for attempt in 0..4 {
                let cseq = self.next_cseq();
                let mut reg = SipMessage::new_request("REGISTER", &uri);
                reg.set_header("Via", &self.via_header(&new_branch()));
                reg.set_header("Max-Forwards", "70");
                reg.set_header("From", &from);
                reg.set_header("To", &to);
                reg.set_header("Call-ID", &call_id);
                reg.set_header("CSeq", &format!("{} REGISTER", cseq));
                reg.set_header("Contact", &self.contact_header());
                reg.set_header("Expires", &expires.to_string());
                reg.set_header("Allow", ALLOW_METHODS);
                reg.set_header("Supported", SUPPORTED_FEATURES);
                reg.set_header("User-Agent", &user_agent);
                if let Some((ref n, ref v)) = auth {
                    reg.set_header(n, v);
                }

                let resp = self
                    .send_and_wait_final(&reg, &mut rx, "REGISTER", cseq, Duration::from_secs(8))
                    .await?;
                let code = resp.status_code().unwrap_or(0);
                match code {
                    200..=299 => {
                        let granted = granted_expires(&resp, expires, self.advertised_addr());
                        info!(
                            "SIP Registration successful for {} (granted {}s)",
                            self.config.username, granted
                        );
                        return Ok(granted);
                    }
                    401 | 407 if attempt < 2 => {
                        let ch = resp
                            .get_header("WWW-Authenticate")
                            .or_else(|| resp.get_header("Proxy-Authenticate"))
                            .ok_or_else(|| anyhow!("Missing WWW-Authenticate header in challenge"))?;
                        auth = Some(
                            DigestAuth::authorize(
                                ch,
                                code == 407,
                                self.config.auth_user(),
                                &self.config.password,
                                "REGISTER",
                                &uri,
                            )
                            .ok_or_else(|| anyhow!("Failed to parse challenge header: {}", ch))?,
                        );
                    }
                    423 => {
                        let min = resp
                            .get_header("Min-Expires")
                            .and_then(|v| v.trim().parse::<u32>().ok())
                            .ok_or_else(|| anyhow!("SIP 423 without Min-Expires"))?;
                        expires = min;
                    }
                    _ => {
                        return Err(anyhow!(
                            "SIP registration rejected with status {} {}",
                            code,
                            reason_phrase(&resp)
                        ))
                    }
                }
            }
            Err(anyhow!("SIP registration failed: authentication rejected"))
        }
        .await;

        self.unregister_transaction(&call_id).await;
        result
    }

    /// Subscribes to SwyxWare's proprietary device event package (`Event: x-ippbx`),
    /// sent right after `REGISTER 200 OK` for SwyxWare device state updates.
    pub async fn subscribe_swyx_events(&self, expires: u32) -> Result<()> {
        let call_id = self.swyx_sub_call_id.clone();
        let uri_user = self.config.uri_user();
        let req_uri = format!("sip:{}@{}", uri_user, format_sip_host(&self.config.server_ip));
        let aor = self.config.local_aor();
        let from = format!("<{}>;tag={}", aor, self.swyx_sub_tag);
        let existing_to_tag = self.swyx_sub_remote_tag.read().ok().and_then(|g| g.clone());
        let to = match existing_to_tag {
            Some(ref t) => format!("<{}>;tag={}", aor, t),
            None => format!("<{}>", aor),
        };
        let user_agent = self.config.user_agent();

        let mut rx = self.register_transaction(&call_id).await;
        let mut auth: Option<(String, String)> = None;

        let res: Result<()> = async {
            for attempt in 0..3 {
                let cseq = self.next_cseq();
                let mut sub = SipMessage::new_request("SUBSCRIBE", &req_uri);
                sub.set_header("Via", &self.via_header(&new_branch()));
                sub.set_header("Max-Forwards", "70");
                sub.set_header("Contact", &self.contact_header());
                sub.set_header("To", &to);
                sub.set_header("From", &from);
                sub.set_header("Call-ID", &call_id);
                sub.set_header("CSeq", &format!("{} SUBSCRIBE", cseq));
                sub.set_header("Expires", &expires.to_string());
                sub.set_header("Allow", ALLOW_METHODS);
                sub.set_header("User-Agent", &user_agent);
                sub.set_header("Event", "x-ippbx");
                if let Some((ref n, ref v)) = auth {
                    sub.set_header(n, v);
                }

                let resp = self
                    .send_and_wait_final(&sub, &mut rx, "SUBSCRIBE", cseq, Duration::from_secs(5))
                    .await?;
                let code = resp.status_code().unwrap_or(0);
                match code {
                    200..=299 => {
                        if expires == 0 {
                            if let Ok(mut g) = self.swyx_sub_remote_tag.write() {
                                *g = None;
                            }
                        } else if let Some(t) = resp.to_tag() {
                            if let Ok(mut g) = self.swyx_sub_remote_tag.write() {
                                *g = Some(t);
                            }
                        }
                        info!("Swyx Event: x-ippbx subscription active (Expires {})", expires);
                        return Ok(());
                    }
                    401 | 407 if attempt < 2 => {
                        let ch = resp
                            .get_header("WWW-Authenticate")
                            .or_else(|| resp.get_header("Proxy-Authenticate"))
                            .ok_or_else(|| anyhow!("Missing authenticate header in SUBSCRIBE challenge"))?;
                        auth = Some(
                            DigestAuth::authorize(
                                ch,
                                code == 407,
                                self.config.auth_user(),
                                &self.config.password,
                                "SUBSCRIBE",
                                &req_uri,
                            )
                            .ok_or_else(|| anyhow!("Failed to parse challenge in SUBSCRIBE"))?,
                        );
                    }
                    _ => {
                        return Err(anyhow!(
                            "SUBSCRIBE x-ippbx rejected with {} {}",
                            code,
                            reason_phrase(&resp)
                        ));
                    }
                }
            }
            Err(anyhow!("SUBSCRIBE x-ippbx authentication failed"))
        }
        .await;

        self.unregister_transaction(&call_id).await;
        res
    }

    async fn perform_subscribe(
        &self,
        event_name: &str,
        accept_header: &str,
        target_uri: &str,
        call_id: String,
        local_tag: String,
        existing_remote_tag: Option<String>,
        mut expires: u32,
    ) -> Result<SubscribeOutcome> {
        let from = format!("<{}>;tag={}", self.config.local_aor(), local_tag);
        let to = match existing_remote_tag {
            Some(ref rt) => format!("<{}>;tag={}", target_uri, rt),
            None => format!("<{}>", target_uri),
        };
        let user_agent = self.config.user_agent();

        let mut rx = self.register_transaction(&call_id).await;
        let mut auth: Option<(String, String)> = None;

        let res: Result<SubscribeOutcome> = async {
            for attempt in 0..4 {
                let cseq = self.next_cseq();
                let mut sub = SipMessage::new_request("SUBSCRIBE", target_uri);
                sub.set_header("Via", &self.via_header(&new_branch()));
                sub.set_header("Max-Forwards", "70");
                sub.set_header("Contact", &self.contact_header());
                sub.set_header("From", &from);
                sub.set_header("To", &to);
                sub.set_header("Call-ID", &call_id);
                sub.set_header("CSeq", &format!("{} SUBSCRIBE", cseq));
                sub.set_header("Expires", &expires.to_string());
                sub.set_header("Event", event_name);
                sub.set_header("Accept", accept_header);
                sub.set_header("Allow", ALLOW_METHODS);
                sub.set_header("User-Agent", &user_agent);
                if let Some((ref n, ref v)) = auth {
                    sub.set_header(n, v);
                }

                let resp = self
                    .send_and_wait_final(&sub, &mut rx, "SUBSCRIBE", cseq, Duration::from_secs(5))
                    .await?;
                let code = resp.status_code().unwrap_or(0);
                match code {
                    200..=299 => {
                        if expires == 0 {
                            return Ok(SubscribeOutcome::Unsubscribed);
                        }
                        let granted_expires = resp
                            .get_header("Expires")
                            .and_then(|v| v.trim().parse::<u32>().ok())
                            .filter(|&v| v > 0)
                            .unwrap_or(expires);
                        let remote_tag = resp.to_tag().or(existing_remote_tag.clone());
                        return Ok(SubscribeOutcome::Subscribed {
                            state: SubscriptionState {
                                call_id: call_id.clone(),
                                local_tag: local_tag.clone(),
                                remote_tag,
                                expires: granted_expires,
                                last_refresh: Instant::now(),
                            },
                            granted_expires,
                        });
                    }
                    401 | 407 if attempt < 2 => {
                        let ch = resp
                            .get_header("WWW-Authenticate")
                            .or_else(|| resp.get_header("Proxy-Authenticate"))
                            .ok_or_else(|| {
                                anyhow!("Missing authenticate header in {} SUBSCRIBE", event_name)
                            })?;
                        auth = Some(
                            DigestAuth::authorize(
                                ch,
                                code == 407,
                                self.config.auth_user(),
                                &self.config.password,
                                "SUBSCRIBE",
                                target_uri,
                            )
                            .ok_or_else(|| {
                                anyhow!("Failed to parse challenge in {} SUBSCRIBE", event_name)
                            })?,
                        );
                    }
                    423 => {
                        expires = resp
                            .get_header("Min-Expires")
                            .and_then(|v| v.trim().parse::<u32>().ok())
                            .unwrap_or(600);
                    }
                    405 | 489 | 501 => return Ok(SubscribeOutcome::EventUnsupported(code)),
                    _ => return Ok(SubscribeOutcome::Rejected(code)),
                }
            }
            Ok(SubscribeOutcome::Rejected(0))
        }
        .await;

        self.unregister_transaction(&call_id).await;
        res
    }

    /// Subscribes (or unsubscribes when `expires == 0`) to a colleague extension's RFC 4235
    /// Busy Lamp Field (`Event: dialog`, `Accept: application/dialog-info+xml`).
    ///
    /// Returns `Ok(true)` if the server accepted the subscription, or `Ok(false)` if the
    /// server/extension does not support BLF (automatically disabling further BLF requests
    /// on 405/489/501 so non-BLF servers like FRITZ!Box or Sipgate are never spammed).
    pub async fn subscribe_blf(&self, target_extension: &str, expires: u32) -> Result<bool> {
        let target: String = target_extension
            .trim()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if target.is_empty() {
            return Ok(false);
        }
        if expires > 0 && !self.blf_supported.load(Ordering::SeqCst) {
            return Ok(false);
        }

        let existing = self.blf_subscriptions.lock().await.get(&target).cloned();
        if expires == 0 && existing.is_none() {
            return Ok(false);
        }

        let (call_id, local_tag, existing_remote_tag) = match existing {
            Some(s) => (s.call_id, s.local_tag, s.remote_tag),
            None => (format!("blf-{}", Uuid::new_v4().simple()), new_tag(), None),
        };

        let realm_host = format_sip_host(&self.config.realm);
        let target_uri = if target.starts_with("sip:") || target.starts_with("sips:") {
            target.clone()
        } else {
            format!("sip:{}@{}", escape_user(&target), realm_host)
        };

        match self
            .perform_subscribe(
                "dialog",
                "application/dialog-info+xml",
                &target_uri,
                call_id,
                local_tag,
                existing_remote_tag,
                expires,
            )
            .await?
        {
            SubscribeOutcome::Subscribed {
                state,
                granted_expires,
            } => {
                self.blf_subscriptions
                    .lock()
                    .await
                    .insert(target.clone(), state);
                info!(
                    "SIP BLF (Event: dialog) subscribed for {} ({}s)",
                    target, granted_expires
                );
                Ok(true)
            }
            SubscribeOutcome::Unsubscribed => {
                self.blf_subscriptions.lock().await.remove(&target);
                debug!("BLF unsubscribed for {}", target);
                Ok(true)
            }
            SubscribeOutcome::EventUnsupported(code) => {
                info!(
                    "SIP server does not support RFC 4235 BLF (SIP {}) — disabling BLF subscriptions",
                    code
                );
                self.blf_supported.store(false, Ordering::SeqCst);
                self.blf_subscriptions.lock().await.remove(&target);
                Ok(false)
            }
            SubscribeOutcome::Rejected(code) => {
                if matches!(code, 403 | 404 | 480 | 481 | 603) {
                    debug!("BLF target {} not subscribable (SIP {})", target, code);
                    self.blf_subscriptions.lock().await.remove(&target);
                } else {
                    debug!("BLF SUBSCRIBE for {} returned SIP {}", target, code);
                }
                Ok(false)
            }
        }
    }

    /// Synchronizes active RFC 4235 BLF subscriptions to match `targets` (e.g. pinned speed dials):
    /// unsubscribes removed targets and subscribes newly added ones (capped at 32 extensions).
    pub async fn sync_blf_targets(&self, targets: &[String]) {
        const MAX_BLF_TARGETS: usize = 32;
        let mut desired: Vec<String> = Vec::new();
        for raw in targets {
            let clean: String = raw.trim().chars().filter(|c| !c.is_whitespace()).collect();
            if clean.is_empty() || clean == self.config.username || desired.contains(&clean) {
                continue;
            }
            desired.push(clean);
            if desired.len() >= MAX_BLF_TARGETS {
                break;
            }
        }

        let current_keys: Vec<String> = self
            .blf_subscriptions
            .lock()
            .await
            .keys()
            .cloned()
            .collect();

        // Unsubscribe removed extensions
        for old in &current_keys {
            if !desired.contains(old) {
                let _ = self.subscribe_blf(old, 0).await;
            }
        }

        if !self.blf_supported.load(Ordering::SeqCst) {
            return;
        }

        // Subscribe new extensions
        for target in &desired {
            if !self.blf_supported.load(Ordering::SeqCst) {
                break;
            }
            if !current_keys.contains(target) {
                if let Err(e) = self.subscribe_blf(target, 600).await {
                    debug!("BLF subscribe for {} skipped: {}", target, e);
                }
            }
        }
    }

    /// Unsubscribes all active RFC 4235 BLF subscriptions cleanly (`Expires: 0`).
    pub async fn unsubscribe_all_blf(&self) {
        let keys: Vec<String> = self
            .blf_subscriptions
            .lock()
            .await
            .keys()
            .cloned()
            .collect();
        for target in keys {
            let _ = self.subscribe_blf(&target, 0).await;
        }
    }

    /// Refreshes active BLF subscriptions whose lifetime is past halfway (or all on reconnect).
    async fn refresh_due_blf_subscriptions(&self, force_all: bool) {
        if !self.blf_supported.load(Ordering::SeqCst) {
            return;
        }
        let due: Vec<(String, u32)> = {
            let mut guard = self.blf_subscriptions.lock().await;
            let mut list = Vec::new();
            for (target, sub) in guard.iter_mut() {
                if force_all {
                    sub.remote_tag = None;
                    list.push((target.clone(), sub.expires.max(300)));
                } else {
                    let half = Duration::from_secs(((sub.expires / 2) as u64).clamp(60, 600));
                    if sub.last_refresh.elapsed() >= half {
                        list.push((target.clone(), sub.expires.max(300)));
                    }
                }
            }
            list
        };
        for (target, exp) in due {
            if !self.blf_supported.load(Ordering::SeqCst) {
                break;
            }
            let _ = self.subscribe_blf(&target, exp).await;
        }
    }

    /// Spawns a background task that keeps the SIP registration alive (refresh at half the
    /// granted lifetime, immediate re-register after TCP/TLS reconnect, fast retry after failures,
    /// and RFC 5626 25s CRLF NAT keepalives). Stops automatically when the client is dropped.
    pub fn start_registration_keeper(
        self: &Arc<Self>,
        requested_expires: u32,
    ) -> tokio::task::JoinHandle<()> {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut last_sub_refresh = Instant::now();
            let mut last_reg_attempt = Instant::now();
            let mut keepalive_tick = tokio::time::interval(NAT_KEEPALIVE_INTERVAL);
            // Skip immediate tick at t=0
            keepalive_tick.tick().await;

            loop {
                let (was_registered, wait_dur, notify) = {
                    let Some(client) = weak.upgrade() else { break };
                    if client.deregistered.load(Ordering::SeqCst) {
                        break;
                    }
                    let reg = client.is_registered();
                    let interval = if reg {
                        let granted = client.last_expires.load(Ordering::SeqCst).max(40);
                        Duration::from_secs(((granted / 2) as u64).clamp(20, 600))
                    } else {
                        Duration::from_secs(15)
                    };
                    let remaining = interval.saturating_sub(last_reg_attempt.elapsed());
                    (reg, remaining, client.reconnect_notify.clone())
                };

                let mut trigger_register = false;
                let mut reconnected = false;
                tokio::select! {
                    _ = tokio::time::sleep(wait_dur) => {
                        trigger_register = true;
                    }
                    _ = notify.notified() => {
                        info!("SIP transport reconnected — triggering immediate re-REGISTER");
                        trigger_register = true;
                        reconnected = true;
                    }
                    _ = keepalive_tick.tick() => {
                        if let Some(client) = weak.upgrade() {
                            if client.deregistered.load(Ordering::SeqCst) {
                                break;
                            }
                            if client.is_registered() {
                                let _ = client.transport.send_keepalive_crlf(client.server_addr()).await;
                                client.refresh_due_blf_subscriptions(false).await;
                                client.refresh_due_mwi_subscription(false).await;
                            }
                        } else {
                            break;
                        }
                    }
                }

                if !trigger_register {
                    continue;
                }

                let Some(client) = weak.upgrade() else { break };
                if client.deregistered.load(Ordering::SeqCst) {
                    break;
                }
                last_reg_attempt = Instant::now();
                match client.register_with_expiry(requested_expires).await {
                    Ok(_) => {
                        if client.swyx_context().is_some()
                            && (!was_registered
                                || last_sub_refresh.elapsed() >= Duration::from_secs(1500))
                        {
                            if client.subscribe_swyx_events(requested_expires).await.is_ok() {
                                last_sub_refresh = Instant::now();
                            }
                        }
                        client.refresh_due_blf_subscriptions(reconnected || !was_registered).await;
                        client.refresh_due_mwi_subscription(reconnected || !was_registered).await;
                    }
                    Err(e) => {
                        warn!("SIP re-registration failed: {}", e);
                    }
                }
            }
        })
    }

    /// Dials an outbound phone number or extension, establishing a call with RTP/SRTP audio.
    /// Returns once the call is answered (or fails / is cancelled).
    pub async fn dial(&self, target_number: &str) -> Result<ActiveCall> {
        let call_id = generate_call_id();
        self.dial_with_call_id(&call_id, target_number).await
    }

    /// Like [`SipClient::dial`] but with a caller-provided Call-ID, so that the call can be
    /// cancelled via [`SipClient::cancel_outgoing`] while it is still ringing.
    pub async fn dial_with_call_id(&self, call_id: &str, target_number: &str) -> Result<ActiveCall> {
        let trimmed_uri = target_number
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .trim();
        let is_sip_uri = trimmed_uri.starts_with("sip:") || trimmed_uri.starts_with("sips:");
        let target_clean: String = if is_sip_uri {
            trimmed_uri.chars().filter(|c| !c.is_whitespace()).collect()
        } else {
            trimmed_uri
                .chars()
                .filter(|c| !c.is_whitespace() && !matches!(c, '/' | '-' | '(' | ')'))
                .collect()
        };
        if target_clean.is_empty() {
            return Err(anyhow!("No phone number provided"));
        }
        let swyx_ctx = self.swyx_context();
        let realm_host = format_sip_host(&self.config.realm);
        let (request_uri, to_header) = if is_sip_uri {
            (target_clean.clone(), format!("<{}>", target_clean))
        } else if swyx_ctx.is_some() {
            let escaped = escape_user(&target_clean);
            (
                format!(
                    "sip:{}@{}",
                    escaped,
                    format_host_port(&self.config.server_ip, self.config.server_port)
                ),
                format!("<sip:{}@{};user=phone;x-sendingcomplete>", escaped, realm_host),
            )
        } else {
            let uri = format!("sip:{}@{}", escape_user(&target_clean), realm_host);
            let hdr = format!("<{}>", uri);
            (uri, hdr)
        };
        info!(
            "Dialing {} via SIP ({:?}, To: {}, Call-ID: {})",
            request_uri, self.config.transport, to_header, call_id
        );

        if self.take_pre_cancelled(call_id).await {
            info!(
                "Outgoing call {} was cancelled before RTP bind/INVITE — aborting dial",
                call_id
            );
            return Err(anyhow!("Call canceled"));
        }

        let (rtp, media_ip, media_port) = self.bind_rtp_and_media_addr().await?;
        if self.take_pre_cancelled(call_id).await {
            info!(
                "Outgoing call {} was cancelled during RTP/STUN setup — aborting dial",
                call_id
            );
            rtp.stop();
            return Err(anyhow!("Call canceled"));
        }
        let mut rx = self.register_transaction(call_id).await;
        self.outgoing
            .lock()
            .await
            .insert(call_id.to_string(), OutgoingInvite { cancel_requested: false });

        let result = self
            .run_outgoing_invite(
                call_id,
                &request_uri,
                &to_header,
                &target_clean,
                swyx_ctx.as_ref(),
                &rtp,
                &media_ip,
                media_port,
                &mut rx,
            )
            .await;

        self.unregister_transaction(call_id).await;
        self.outgoing.lock().await.remove(call_id);

        if result.is_err() {
            rtp.stop();
        }
        result
    }

    /// Requests cancellation of a still ringing outgoing call. Returns false if no such call is
    /// currently in `outgoing` (while still recording the Call-ID in `pre_cancelled` so a racing
    /// `dial_with_call_id` aborts before sending an INVITE).
    pub async fn cancel_outgoing(&self, call_id: &str) -> bool {
        if let Some(o) = self.outgoing.lock().await.get_mut(call_id) {
            info!("Cancel requested for outgoing call {}", call_id);
            o.cancel_requested = true;
            return true;
        }
        let mut pre = self.pre_cancelled.lock().await;
        let now = Instant::now();
        pre.retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(30));
        pre.insert(call_id.to_string(), now);
        false
    }

    async fn take_pre_cancelled(&self, call_id: &str) -> bool {
        self.pre_cancelled.lock().await.remove(call_id).is_some()
    }

    async fn cancel_requested(&self, call_id: &str) -> bool {
        self.outgoing
            .lock()
            .await
            .get(call_id)
            .map(|o| o.cancel_requested)
            .unwrap_or(false)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_outgoing_invite(
        &self,
        call_id: &str,
        request_uri: &str,
        to_header: &str,
        target_number: &str,
        swyx_ctx: Option<&SwyxLineContext>,
        rtp: &Arc<RtpSession>,
        media_ip: &str,
        media_port: u16,
        rx: &mut mpsc::Receiver<SipMessage>,
    ) -> Result<ActiveCall> {
        let mut offer_srtp = match self.config.srtp {
            SrtpMode::Required => true,
            SrtpMode::Optional => self.config.transport.is_encrypted(),
            SrtpMode::Disabled => false,
        };
        let allow_srtp_fallback = self.config.srtp == SrtpMode::Optional;
        let mut did_srtp_fallback = false;

        let from_tag = new_tag();
        let from_header = format!("<{}>;tag={}", self.config.local_aor(), from_tag);
        let ring_deadline = Instant::now() + MAX_RING_TIME;
        let reliable = self.transport.is_reliable();

        let mut auth: Option<(String, String)> = None;
        let mut auth_attempts = 0;
        let mut ringing_emitted = false;
        let mut cancel_sent_at: Option<Instant> = None;
        let mut timed_out = false;

        loop {
            let local_crypto_offers: Vec<SdesCryptoAttribute> = if offer_srtp {
                SdesCryptoAttribute::generate_default_offers()
            } else {
                Vec::new()
            };
            let sdp_offer = SdpSession::build_offer_with_crypto(
                media_ip,
                media_port,
                MediaDirection::SendRecv,
                if offer_srtp {
                    Some(&local_crypto_offers)
                } else {
                    None
                },
            );

            let cseq = self.next_cseq();
            let mut inv = SipMessage::new_request("INVITE", request_uri);
            inv.set_header("Via", &self.via_header(&new_branch()));
            inv.set_header("Max-Forwards", "70");
            inv.set_header("From", &from_header);
            inv.set_header("To", to_header);
            inv.set_header("Call-ID", call_id);
            inv.set_header("CSeq", &format!("{} INVITE", cseq));
            inv.set_header("Contact", &self.contact_header());
            inv.set_header("Allow", ALLOW_METHODS);
            inv.set_header("Supported", SUPPORTED_FEATURES);
            inv.set_header("User-Agent", &self.config.user_agent());
            if let Some(swyx) = swyx_ctx {
                if !swyx.own_extension.is_empty() {
                    let realm_host = format_sip_host(&self.config.realm);
                    let ppi = match swyx
                        .display_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(name) => format!(
                            "\"{}\" <sip:{}@{};user=phone>",
                            name.replace('"', ""),
                            escape_user(&swyx.own_extension),
                            realm_host
                        ),
                        None => format!(
                            "<sip:{}@{};user=phone>",
                            escape_user(&swyx.own_extension),
                            realm_host
                        ),
                    };
                    inv.set_header("P-Preferred-Identity", &ppi);
                }
                inv.set_header("P-Early-Media", "supported");
                inv.set_header("X-IPPBXCallType", "0");
                if swyx.user_id > 0 {
                    inv.set_header("X-IPPBXOrigUserID", &swyx.user_id.to_string());
                }
                inv.set_header("X-IPPBXOrigSiteID", &swyx.site_id.max(1).to_string());
            }
            inv.set_header("Content-Type", "application/sdp");
            if let Some((ref n, ref v)) = auth {
                inv.set_header(n, v);
            }
            inv.body = sdp_offer.as_bytes().to_vec();
            let raw = inv.serialize();
            debug!("Sending SIP INVITE:\n{}", String::from_utf8_lossy(&raw));
            self.transport.send_to(&raw, self.server_addr()).await?;

            let mut any_response = false;
            let mut retx_interval = T1;
            let mut next_retx = Instant::now() + T1;
            let timer_b = Instant::now() + T1 * 64;

            let next_attempt = loop {
                if Instant::now() >= ring_deadline && cancel_sent_at.is_none() && !timed_out {
                    info!("Outgoing call {} not answered within {:?} - cancelling", call_id, MAX_RING_TIME);
                    timed_out = true;
                    self.cancel_outgoing(call_id).await;
                }
                let cancel_requested = self.cancel_requested(call_id).await;
                if cancel_requested && cancel_sent_at.is_none() {
                    if any_response {
                        self.send_message(&cancel_for(&inv)).await?;
                        cancel_sent_at = Some(Instant::now());
                        info!("CANCEL sent for outgoing call {}", call_id);
                    } else if Instant::now() + Duration::from_secs(28) > timer_b {
                        return Err(anyhow!("Call canceled"));
                    }
                }
                if let Some(t) = cancel_sent_at {
                    if t.elapsed() > Duration::from_secs(8) {
                        return Err(anyhow!("Call canceled"));
                    }
                }
                if !any_response && Instant::now() >= timer_b {
                    return Err(anyhow!("No response from SIP server (timeout)"));
                }

                let msg = match tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
                    Ok(Some(m)) => m,
                    Ok(None) => return Err(anyhow!("SIP transaction channel closed")),
                    Err(_) => {
                        if !reliable
                            && !any_response
                            && !cancel_requested
                            && Instant::now() >= next_retx
                        {
                            let _ = self.transport.send_to(&raw, self.server_addr()).await;
                            retx_interval *= 2;
                            next_retx = Instant::now() + retx_interval;
                        }
                        continue;
                    }
                };

                if !matches_cseq(&msg, cseq, "INVITE") {
                    continue;
                }
                any_response = true;
                let code = msg.status_code().unwrap_or(0);

                match code {
                    100..=199 => {
                        if (code == 180 || code == 183) && !ringing_emitted {
                            info!("Call {} ringing at destination ({})", call_id, code);
                            ringing_emitted = true;
                            let _ = self
                                .event_tx
                                .send(SipEvent::CallRinging {
                                    call_id: call_id.to_string(),
                                })
                                .await;
                        }
                        let body = String::from_utf8_lossy(&msg.body).to_string();
                        if body.contains("m=audio")
                            && cancel_sent_at.is_none()
                            && !self.cancel_requested(call_id).await
                        {
                            if let Some(sdp) = apply_remote_sdp(rtp, &body) {
                                if offer_srtp {
                                    if let Some((local_c, peer_c)) =
                                        match_answer_crypto(&local_crypto_offers, &sdp.crypto_attrs)
                                    {
                                        rtp.set_srtp(
                                            SrtpContext::from_crypto(local_c),
                                            SrtpContext::from_crypto(peer_c),
                                        );
                                    }
                                }
                                rtp.start();
                            }
                        }
                    }
                    200..=299 => {
                        let remote_tag = msg.to_tag();
                        let remote_to = msg.get_header("To").unwrap_or(to_header).to_string();
                        let remote_target =
                            msg.contact_uri().unwrap_or_else(|| request_uri.to_string());
                        // RFC 3261 §12.1.2: UAC route set is the reversed Record-Route list
                        let mut route_set = parse_record_route_list(msg.get_header("Record-Route"));
                        route_set.reverse();

                        let body = String::from_utf8_lossy(&msg.body).to_string();
                        let mut negotiated_local_crypto: Option<SdesCryptoAttribute> = None;
                        if body.contains("m=audio")
                            && cancel_sent_at.is_none()
                            && !self.cancel_requested(call_id).await
                        {
                            if let Some(sdp) = apply_remote_sdp(rtp, &body) {
                                if offer_srtp {
                                    if let Some((local_c, peer_c)) =
                                        match_answer_crypto(&local_crypto_offers, &sdp.crypto_attrs)
                                    {
                                        rtp.set_srtp(
                                            SrtpContext::from_crypto(local_c),
                                            SrtpContext::from_crypto(peer_c),
                                        );
                                        negotiated_local_crypto = Some(local_c.clone());
                                    } else if self.config.srtp == SrtpMode::Required {
                                        warn!("SRTP required, but 200 OK did not negotiate a supported SDES suite");
                                        // Send ACK + BYE so peer cleans up the dialog cleanly
                                        let mut ack = SipMessage::new_request("ACK", &remote_target);
                                        ack.set_header("Via", &self.via_header(&new_branch()));
                                        ack.set_header("Max-Forwards", "70");
                                        apply_route_set(&mut ack, &route_set);
                                        ack.set_header("From", &from_header);
                                        ack.set_header("To", &remote_to);
                                        ack.set_header("Call-ID", call_id);
                                        ack.set_header("CSeq", &format!("{} ACK", cseq));
                                        let _ = self.send_message(&ack).await;
                                        let reject_call = ActiveCall {
                                            call_id: call_id.to_string(),
                                            remote_tag,
                                            local_tag: from_tag.clone(),
                                            target_number: target_number.to_string(),
                                            cseq,
                                            rtp_session: Some(rtp.clone()),
                                            on_hold: false,
                                            local_header: from_header.clone(),
                                            remote_header: remote_to,
                                            remote_target,
                                            is_incoming: false,
                                            route_set,
                                            local_crypto: None,
                                            media_ip: media_ip.to_string(),
                                            media_port,
                                        };
                                        let _ = self.hangup(&reject_call).await;
                                        return Err(anyhow!(
                                            "Remote peer does not support SRTP encryption"
                                        ));
                                    } else {
                                        rtp.clear_srtp();
                                    }
                                }
                            }
                        } else {
                            warn!("200 OK for call {} without SDP answer", call_id);
                        }

                        // ACK for 2xx (new transaction, fresh branch)
                        let mut ack = SipMessage::new_request("ACK", &remote_target);
                        ack.set_header("Via", &self.via_header(&new_branch()));
                        ack.set_header("Max-Forwards", "70");
                        apply_route_set(&mut ack, &route_set);
                        ack.set_header("Contact", &self.contact_header());
                        ack.set_header("From", &from_header);
                        ack.set_header("To", &remote_to);
                        ack.set_header("Call-ID", call_id);
                        ack.set_header("CSeq", &format!("{} ACK", cseq));
                        ack.set_header("User-Agent", &self.config.user_agent());
                        if let Some((ref n, ref v)) = auth {
                            ack.set_header(n, v);
                        }
                        let ack_raw = ack.serialize();
                        self.transport.send_to(&ack_raw, self.server_addr()).await?;

                        let call = ActiveCall {
                            call_id: call_id.to_string(),
                            remote_tag,
                            local_tag: from_tag.clone(),
                            target_number: target_number.to_string(),
                            cseq,
                            rtp_session: Some(rtp.clone()),
                            on_hold: false,
                            local_header: from_header.clone(),
                            remote_header: remote_to,
                            remote_target,
                            is_incoming: false,
                            route_set,
                            local_crypto: negotiated_local_crypto.clone(),
                            media_ip: media_ip.to_string(),
                            media_port,
                        };

                        if cancel_sent_at.is_some() || self.cancel_requested(call_id).await {
                            info!("Call {} answered after cancel - hanging up", call_id);
                            let _ = self.hangup(&call).await;
                            return Err(anyhow!("Call canceled"));
                        }

                        rtp.start();
                        self.established.lock().await.insert(
                            call_id.to_string(),
                            DialogState {
                                rtp: Some(rtp.clone()),
                                ok_response: None,
                                ack_received: Arc::new(AtomicBool::new(true)),
                                ack_request: Some(ack_raw),
                                local_crypto: negotiated_local_crypto,
                                media_ip: media_ip.to_string(),
                                media_port,
                            },
                        );
                        info!("Call {} answered (200 OK, srtp={})", call_id, rtp.is_encrypted());
                        return Ok(call);
                    }
                    401 | 407 => {
                        self.send_message(&ack_for_non2xx(&inv, &msg)).await?;
                        if cancel_sent_at.is_some() || self.cancel_requested(call_id).await {
                            return Err(anyhow!("Call canceled"));
                        }
                        auth_attempts += 1;
                        if auth_attempts > 2 {
                            return Err(anyhow!(sip_failure_reason(code, &reason_phrase(&msg))));
                        }
                        let ch = msg
                            .get_header("Proxy-Authenticate")
                            .or_else(|| msg.get_header("WWW-Authenticate"))
                            .ok_or_else(|| anyhow!("Missing authenticate header in INVITE challenge"))?;
                        auth = Some(
                            DigestAuth::authorize(
                                ch,
                                code == 407,
                                self.config.auth_user(),
                                &self.config.password,
                                "INVITE",
                                request_uri,
                            )
                            .ok_or_else(|| anyhow!("Failed to parse challenge in INVITE"))?,
                        );
                        break true;
                    }
                    415 | 488 if offer_srtp && allow_srtp_fallback && !did_srtp_fallback => {
                        self.send_message(&ack_for_non2xx(&inv, &msg)).await?;
                        info!(
                            "Server rejected RTP/SAVP (SIP {}) — automatically retrying call {} with plain RTP",
                            code, call_id
                        );
                        offer_srtp = false;
                        did_srtp_fallback = true;
                        rtp.clear_srtp();
                        break true;
                    }
                    300..=699 => {
                        self.send_message(&ack_for_non2xx(&inv, &msg)).await?;
                        if code == 487 && (cancel_sent_at.is_some() || timed_out) {
                            return Err(anyhow!(if timed_out {
                                "No answer (timeout)"
                            } else {
                                "Call canceled"
                            }));
                        }
                        info!("Outgoing call {} failed: {} {}", call_id, code, reason_phrase(&msg));
                        return Err(anyhow!(sip_failure_reason(code, &reason_phrase(&msg))));
                    }
                    _ => {}
                }
            };

            if !next_attempt {
                return Err(anyhow!("Call setup failed"));
            }
        }
    }

    /// Sends a request inside an established dialog (BYE, REFER, INFO, ...) incl. Route set & digest auth
    async fn send_in_dialog_request(
        &self,
        call: &ActiveCall,
        method: &str,
        extra_headers: &[(&str, String)],
        body: Option<(&str, Vec<u8>)>,
    ) -> Result<SipMessage> {
        let mut rx = self.register_transaction(&call.call_id).await;
        let mut auth: Option<(String, String)> = None;

        let result: Result<SipMessage> = async {
            for attempt in 0..3 {
                let cseq = self.next_cseq();
                let mut req = SipMessage::new_request(method, &call.remote_target);
                req.set_header("Via", &self.via_header(&new_branch()));
                apply_route_set(&mut req, &call.route_set);
                req.set_header("Max-Forwards", "70");
                req.set_header("From", &call.local_header);
                req.set_header("To", &call.remote_header);
                req.set_header("Call-ID", &call.call_id);
                req.set_header("CSeq", &format!("{} {}", cseq, method));
                req.set_header("Contact", &self.contact_header());
                req.set_header("User-Agent", &self.config.user_agent());
                for (k, v) in extra_headers {
                    req.set_header(k, v);
                }
                if let Some((ctype, ref bytes)) = body {
                    req.set_header("Content-Type", ctype);
                    req.body = bytes.clone();
                }
                if let Some((ref n, ref v)) = auth {
                    req.set_header(n, v);
                }

                let resp = self
                    .send_and_wait_final(&req, &mut rx, method, cseq, Duration::from_secs(8))
                    .await?;
                let code = resp.status_code().unwrap_or(0);
                if (code == 401 || code == 407) && attempt < 2 {
                    let ch = resp
                        .get_header("Proxy-Authenticate")
                        .or_else(|| resp.get_header("WWW-Authenticate"))
                        .ok_or_else(|| anyhow!("Missing authenticate header in {} challenge", method))?;
                    auth = DigestAuth::authorize(
                        ch,
                        code == 407,
                        self.config.auth_user(),
                        &self.config.password,
                        method,
                        &call.remote_target,
                    );
                    continue;
                }
                return Ok(resp);
            }
            Err(anyhow!("{}: authentication failed", method))
        }
        .await;

        self.unregister_transaction(&call.call_id).await;
        result
    }

    /// Hangs up an active call with BYE
    pub async fn hangup(&self, call: &ActiveCall) -> Result<()> {
        info!("Hanging up call {}", call.call_id);

        if let Some(ref rtp) = call.rtp_session {
            rtp.stop();
        }
        if let Some(d) = self.established.lock().await.remove(&call.call_id) {
            d.ack_received.store(true, Ordering::SeqCst);
        }

        match self.send_in_dialog_request(call, "BYE", &[], None).await {
            Ok(resp) => {
                let code = resp.status_code().unwrap_or(0);
                if (200..300).contains(&code) || code == 481 {
                    info!("Call {} terminated", call.call_id);
                } else {
                    warn!("BYE for call {} answered with {}", call.call_id, code);
                }
            }
            Err(e) => warn!("BYE for call {} not confirmed: {}", call.call_id, e),
        }
        Ok(())
    }

    /// Answers a pending incoming call by sending 200 OK with SDP answer (supporting SRTP & IPv6)
    pub async fn answer_incoming_call(&self, call_id: &str) -> Result<ActiveCall> {
        info!("Answering incoming call {}", call_id);

        let dialog = {
            let mut dialogs = self.active_dialogs.lock().await;
            dialogs.remove(call_id).ok_or_else(|| {
                anyhow!("Call no longer active (already ended or answered elsewhere)")
            })?
        };

        let (rtp, media_ip, media_port) = self.bind_rtp_and_media_addr().await?;
        let mut negotiated_local_crypto: Option<SdesCryptoAttribute> = None;

        let sdp_reply = if dialog.sdp.contains("m=audio") {
            let offer = match apply_remote_sdp(&rtp, &dialog.sdp) {
                Some(o) if o.has_supported_codec => o,
                _ => {
                    let mut resp = SipMessage::new_response(488, "Not Acceptable Here");
                    resp.set_header("Via", &dialog.via);
                    resp.set_header("From", &dialog.from);
                    resp.set_header("To", &add_tag(&dialog.to, &dialog.local_tag));
                    resp.set_header("Call-ID", call_id);
                    resp.set_header("CSeq", &dialog.cseq);
                    let _ = self
                        .transport
                        .send_to(&resp.serialize(), dialog.source_addr)
                        .await;
                    rtp.stop();
                    return Err(anyhow!(
                        "No common audio codec (Opus / G.722 / G.711 not offered)"
                    ));
                }
            };

            // Negotiate SDES-SRTP according to policy
            let reject_srtp_mismatch = match self.config.srtp {
                SrtpMode::Required => !offer.is_srtp || pick_preferred_crypto(&offer.crypto_attrs).is_none(),
                SrtpMode::Disabled => offer.is_srtp,
                SrtpMode::Optional => offer.is_srtp && pick_preferred_crypto(&offer.crypto_attrs).is_none(),
            };
            if reject_srtp_mismatch {
                let mut resp = SipMessage::new_response(488, "Not Acceptable Here");
                resp.set_header("Via", &dialog.via);
                resp.set_header("From", &dialog.from);
                resp.set_header("To", &add_tag(&dialog.to, &dialog.local_tag));
                resp.set_header("Call-ID", call_id);
                resp.set_header("CSeq", &dialog.cseq);
                let _ = self
                    .transport
                    .send_to(&resp.serialize(), dialog.source_addr)
                    .await;
                rtp.stop();
                return Err(anyhow!(
                    "SRTP media encryption mismatch with remote peer (488)"
                ));
            }

            if offer.is_srtp {
                if let Some(peer_crypto) = pick_preferred_crypto(&offer.crypto_attrs) {
                    let local_crypto =
                        SdesCryptoAttribute::generate(peer_crypto.tag, peer_crypto.suite);
                    rtp.set_srtp(
                        SrtpContext::from_crypto(&local_crypto),
                        SrtpContext::from_crypto(peer_crypto),
                    );
                    negotiated_local_crypto = Some(local_crypto);
                }
            }

            SdpSession::build_answer_for_codec_with_crypto(
                &media_ip,
                media_port,
                offer.selected_codec,
                offer.dtmf_payload_type,
                offer.dtmf_clock_rate,
                MediaDirection::answer_for(offer.direction),
                negotiated_local_crypto.as_ref(),
            )
        } else {
            // Delayed Offer: we send an SDP offer now, and the peer sends the answer in ACK
            let offer_srtp = match self.config.srtp {
                SrtpMode::Required => true,
                SrtpMode::Optional => self.config.transport.is_encrypted(),
                SrtpMode::Disabled => false,
            };
            if offer_srtp {
                let c = SdesCryptoAttribute::generate(1, SrtpSuite::AesCm128HmacSha1_80);
                let sdp = SdpSession::build_offer_with_crypto(
                    &media_ip,
                    media_port,
                    MediaDirection::SendRecv,
                    Some(std::slice::from_ref(&c)),
                );
                negotiated_local_crypto = Some(c);
                sdp
            } else {
                SdpSession::build_offer(&media_ip, media_port)
            }
        };
        rtp.start();

        let to_with_tag = add_tag(&dialog.to, &dialog.local_tag);
        let mut resp = SipMessage::new_response(200, "OK");
        resp.set_header("Via", &dialog.via);
        resp.set_header("From", &dialog.from);
        resp.set_header("To", &to_with_tag);
        resp.set_header("Call-ID", call_id);
        resp.set_header("CSeq", &dialog.cseq);
        resp.set_header("Contact", &self.contact_header());
        resp.set_header("Allow", ALLOW_METHODS);
        resp.set_header("Supported", SUPPORTED_FEATURES);
        resp.set_header("User-Agent", &self.config.user_agent());
        if let Some(ref rr) = dialog.record_route {
            resp.set_header("Record-Route", rr);
        }
        resp.set_header("Content-Type", "application/sdp");
        resp.body = sdp_reply.into_bytes();
        let raw = resp.serialize();
        self.transport.send_to(&raw, dialog.source_addr).await?;

        let ack_flag = Arc::new(AtomicBool::new(false));
        self.established.lock().await.insert(
            call_id.to_string(),
            DialogState {
                rtp: Some(rtp.clone()),
                ok_response: Some(raw.clone()),
                ack_received: ack_flag.clone(),
                ack_request: None,
                local_crypto: negotiated_local_crypto.clone(),
                media_ip: media_ip.clone(),
                media_port,
            },
        );

        // 2xx retransmission until ACK arrives (RFC 3261 §13.3.1.4) - UDP only!
        if !self.transport.is_reliable() {
            let tp = self.transport.clone();
            let dest = dialog.source_addr;
            let cid = call_id.to_string();
            tokio::spawn(async move {
                let start = Instant::now();
                let mut interval = T1;
                loop {
                    tokio::time::sleep(interval).await;
                    if ack_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    if start.elapsed() > T1 * 64 {
                        warn!("No ACK received for answered call {}", cid);
                        break;
                    }
                    let _ = tp.send_to(&raw, dest).await;
                    interval = (interval * 2).min(T2);
                }
            });
        }

        let caller_number = extract_user(&dialog.caller_display)
            .or_else(|| extract_user(&dialog.from))
            .unwrap_or_default();
        let remote_target = dialog
            .contact
            .clone()
            .or_else(|| extract_uri(&dialog.from))
            .unwrap_or_else(|| {
                format!("sip:{}@{}", caller_number, format_sip_host(&self.config.realm))
            });
        let route_set = parse_record_route_list(dialog.record_route.as_deref());

        Ok(ActiveCall {
            call_id: call_id.to_string(),
            remote_tag: tag_of(&dialog.from),
            local_tag: dialog.local_tag.clone(),
            target_number: caller_number,
            cseq: 1,
            rtp_session: Some(rtp),
            on_hold: false,
            local_header: to_with_tag,
            remote_header: dialog.from.clone(),
            remote_target,
            is_incoming: true,
            route_set,
            local_crypto: negotiated_local_crypto,
            media_ip,
            media_port,
        })
    }

    /// Rejects a pending incoming call with a status code (e.g. 486 Busy Here or 603 Decline)
    pub async fn reject_incoming_call(&self, call_id: &str, code: u16) -> Result<()> {
        info!("Rejecting incoming call {} with code {}", call_id, code);

        let dialog = {
            let mut dialogs = self.active_dialogs.lock().await;
            dialogs
                .remove(call_id)
                .ok_or_else(|| anyhow!("Incoming call dialog not found: {}", call_id))?
        };

        let reason = match code {
            486 => "Busy Here",
            603 => "Decline",
            480 => "Temporarily Unavailable",
            _ => "User Unavailable",
        };

        let mut resp = SipMessage::new_response(code, reason);
        resp.set_header("Via", &dialog.via);
        resp.set_header("From", &dialog.from);
        resp.set_header("To", &add_tag(&dialog.to, &dialog.local_tag));
        resp.set_header("Call-ID", call_id);
        resp.set_header("CSeq", &dialog.cseq);

        self.transport
            .send_to(&resp.serialize(), dialog.source_addr)
            .await?;
        Ok(())
    }

    /// Deflects a still ringing incoming call to another destination (302 Moved Temporarily)
    pub async fn redirect_incoming_call(&self, call_id: &str, target: &str) -> Result<()> {
        let dialog = {
            let mut dialogs = self.active_dialogs.lock().await;
            dialogs
                .remove(call_id)
                .ok_or_else(|| anyhow!("Incoming call dialog not found: {}", call_id))?
        };
        let target_clean: String = target.chars().filter(|c| !c.is_whitespace()).collect();
        let target_uri = if target_clean.starts_with("sip:") || target_clean.starts_with("sips:") {
            target_clean
        } else {
            format!(
                "sip:{}@{}",
                escape_user(&target_clean),
                format_sip_host(&self.config.realm)
            )
        };
        info!("Redirecting incoming call {} to {}", call_id, target_uri);

        let mut resp = SipMessage::new_response(302, "Moved Temporarily");
        resp.set_header("Via", &dialog.via);
        resp.set_header("From", &dialog.from);
        resp.set_header("To", &add_tag(&dialog.to, &dialog.local_tag));
        resp.set_header("Call-ID", call_id);
        resp.set_header("CSeq", &dialog.cseq);
        resp.set_header("Contact", &format!("<{}>", target_uri));
        self.transport
            .send_to(&resp.serialize(), dialog.source_addr)
            .await?;
        Ok(())
    }

    /// Sends a re-INVITE with the given media direction (hold / unhold), preserving SRTP & Route set
    async fn reinvite(&self, call: &mut ActiveCall, direction: MediaDirection) -> Result<()> {
        let media_ip = if !call.media_ip.is_empty() {
            call.media_ip.clone()
        } else {
            self.advertised_addr().ip().to_string()
        };
        let rtp_port = if call.media_port > 0 {
            call.media_port
        } else {
            call.rtp_session.as_ref().map(|r| r.local_port).unwrap_or(10000)
        };
        let crypto_slice = call.local_crypto.as_ref().map(std::slice::from_ref);
        let sdp_offer =
            SdpSession::build_offer_with_crypto(&media_ip, rtp_port, direction, crypto_slice);

        let mut rx = self.register_transaction(&call.call_id).await;
        let mut auth: Option<(String, String)> = None;

        let result: Result<()> = async {
            for attempt in 0..3 {
                let cseq = self.next_cseq();
                call.cseq = cseq;
                let mut req = SipMessage::new_request("INVITE", &call.remote_target);
                req.set_header("Via", &self.via_header(&new_branch()));
                apply_route_set(&mut req, &call.route_set);
                req.set_header("Max-Forwards", "70");
                req.set_header("From", &call.local_header);
                req.set_header("To", &call.remote_header);
                req.set_header("Call-ID", &call.call_id);
                req.set_header("CSeq", &format!("{} INVITE", cseq));
                req.set_header("Contact", &self.contact_header());
                req.set_header("Allow", ALLOW_METHODS);
                req.set_header("Supported", SUPPORTED_FEATURES);
                req.set_header("User-Agent", &self.config.user_agent());
                req.set_header("Content-Type", "application/sdp");
                if let Some((ref n, ref v)) = auth {
                    req.set_header(n, v);
                }
                req.body = sdp_offer.as_bytes().to_vec();

                let resp = self
                    .send_and_wait_final(&req, &mut rx, "INVITE", cseq, Duration::from_secs(15))
                    .await?;
                let code = resp.status_code().unwrap_or(0);

                if (200..300).contains(&code) {
                    let mut ack = SipMessage::new_request("ACK", &call.remote_target);
                    ack.set_header("Via", &self.via_header(&new_branch()));
                    apply_route_set(&mut ack, &call.route_set);
                    ack.set_header("Max-Forwards", "70");
                    ack.set_header("From", &call.local_header);
                    ack.set_header("To", resp.get_header("To").unwrap_or(&call.remote_header));
                    ack.set_header("Call-ID", &call.call_id);
                    ack.set_header("CSeq", &format!("{} ACK", cseq));
                    if let Some((ref n, ref v)) = auth {
                        ack.set_header(n, v);
                    }
                    self.send_message(&ack).await?;

                    let body = String::from_utf8_lossy(&resp.body).to_string();
                    if body.contains("m=audio") {
                        if let Some(ref rtp) = call.rtp_session {
                            apply_remote_sdp(rtp, &body);
                        }
                    }
                    return Ok(());
                }

                self.send_message(&ack_for_non2xx(&req, &resp)).await?;
                if (code == 401 || code == 407) && attempt < 2 {
                    let ch = resp
                        .get_header("Proxy-Authenticate")
                        .or_else(|| resp.get_header("WWW-Authenticate"))
                        .ok_or_else(|| anyhow!("Missing authenticate header in re-INVITE challenge"))?;
                    auth = DigestAuth::authorize(
                        ch,
                        code == 407,
                        self.config.auth_user(),
                        &self.config.password,
                        "INVITE",
                        &call.remote_target,
                    );
                    continue;
                }
                return Err(anyhow!("re-INVITE rejected by peer: status {}", code));
            }
            Err(anyhow!("re-INVITE: authentication failed"))
        }
        .await;

        self.unregister_transaction(&call.call_id).await;
        result
    }

    /// Puts an active call on hold via re-INVITE with a=sendonly and pauses RTP audio
    pub async fn hold(&self, call: &mut ActiveCall) -> Result<()> {
        if call.on_hold {
            info!("Call {} is already on hold", call.call_id);
            return Ok(());
        }
        info!("Putting call {} on hold...", call.call_id);
        // Pause local RTP BEFORE sending re-INVITE so even if the remote PBX rejects or times
        // out on hold, this call can never leak live microphone or speaker audio into another line.
        if let Some(ref rtp) = call.rtp_session {
            rtp.pause();
        }
        call.on_hold = true;
        if let Err(e) = self.reinvite(call, MediaDirection::SendOnly).await {
            warn!(
                "SIP hold re-INVITE failed for call {} (keeping local RTP paused): {}",
                call.call_id, e
            );
            return Err(e);
        }
        info!("Call {} placed on hold successfully", call.call_id);
        Ok(())
    }

    /// Resumes a held call via re-INVITE with a=sendrecv and resumes RTP audio
    pub async fn unhold(&self, call: &mut ActiveCall) -> Result<()> {
        if !call.on_hold {
            info!("Call {} is not on hold", call.call_id);
            return Ok(());
        }
        info!("Resuming call {} from hold...", call.call_id);
        self.reinvite(call, MediaDirection::SendRecv).await?;
        if let Some(ref rtp) = call.rtp_session {
            rtp.resume();
        }
        call.on_hold = false;
        info!("Call {} resumed from hold successfully", call.call_id);
        Ok(())
    }

    /// Transfers an active call to a new destination via SIP REFER (RFC 3515)
    pub async fn transfer(&self, call: &mut ActiveCall, target: &str) -> Result<()> {
        info!("Initiating call transfer for {} to {}...", call.call_id, target);

        let target_clean: String = target.chars().filter(|c| !c.is_whitespace()).collect();
        let refer_to_uri = if target_clean.starts_with("sip:") || target_clean.starts_with("sips:") {
            target_clean
        } else {
            format!(
                "sip:{}@{}",
                escape_user(&target_clean),
                format_sip_host(&self.config.realm)
            )
        };

        let headers = [
            ("Refer-To", format!("<{}>", refer_to_uri)),
            ("Referred-By", format!("<{}>", self.config.local_aor())),
        ];
        let resp = self.send_in_dialog_request(call, "REFER", &headers, None).await?;
        let code = resp.status_code().unwrap_or(0);
        if (200..300).contains(&code) {
            info!("Call transfer accepted with status {}! Terminating our leg...", code);
            let _ = self.hangup(call).await;
            info!("Transfer of call {} to {} complete", call.call_id, target);
            Ok(())
        } else {
            Err(anyhow!("Transfer rejected by peer with status {}", code))
        }
    }

    /// Performs an attended transfer (consultative transfer): transfers call1 to call2 via SIP REFER with Replaces header (RFC 3891)
    pub async fn attended_transfer(&self, call1: &mut ActiveCall, call2: &ActiveCall) -> Result<()> {
        info!(
            "Initiating Attended Transfer: connecting call {} to call {}",
            call1.call_id, call2.call_id
        );

        let remote_tag = call2.remote_tag.as_deref().unwrap_or("");
        let replaces_param = format!(
            "Replaces={}%3Bto-tag%3D{}%3Bfrom-tag%3D{}",
            call2.call_id.replace('@', "%40"),
            remote_tag,
            call2.local_tag
        );
        let refer_to_target = if call2.target_number.starts_with("sip:") || call2.target_number.starts_with("sips:") {
            call2.target_number.clone()
        } else if !call2.target_number.is_empty() && !call2.target_number.contains('<') {
            format!(
                "sip:{}@{}",
                escape_user(&call2.target_number),
                format_sip_host(&self.config.realm)
            )
        } else {
            call2.remote_target.clone()
        };

        let headers = [
            ("Refer-To", format!("<{}?{}>", refer_to_target, replaces_param)),
            ("Referred-By", format!("<{}>", self.config.local_aor())),
        ];
        let resp = self.send_in_dialog_request(call1, "REFER", &headers, None).await?;
        let code = resp.status_code().unwrap_or(0);
        if !(200..300).contains(&code) {
            return Err(anyhow!("Attended transfer rejected by peer with status {}", code));
        }

        info!("Attended transfer accepted with status {}! Terminating our legs...", code);
        let _ = self.hangup(call1).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        if self.established.lock().await.contains_key(&call2.call_id) {
            let _ = self.hangup(call2).await;
        }
        info!("Attended transfer of call {} to {} complete", call1.call_id, call2.call_id);
        Ok(())
    }

    /// Sends a lightweight SIP OPTIONS keepalive packet to maintain NAT pinholes
    pub async fn send_keepalive(&self) -> Result<()> {
        let realm_host = format_sip_host(&self.config.realm);
        let uri = format!("sip:{}", realm_host);
        let mut msg = SipMessage::new_request("OPTIONS", &uri);
        msg.set_header("Via", &self.via_header(&format!("z9hG4bKkeepalive{}", Uuid::new_v4().simple())));
        msg.set_header("Max-Forwards", "70");
        msg.set_header("From", &format!("<{}>;tag={}", self.config.local_aor(), new_tag()));
        msg.set_header("To", &format!("<sip:{}>", realm_host));
        msg.set_header("Call-ID", &format!("keepalive-{}@{}", Uuid::new_v4(), self.config.local_ip));
        msg.set_header("CSeq", &format!("{} OPTIONS", self.next_cseq()));

        self.send_message(&msg).await
    }

    /// Spawns a background task maintaining NAT keepalive every `interval_secs` and re-registering
    pub fn start_keepalive_task(self: Arc<Self>, interval_secs: u64) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut tick_count = 0u64;
            loop {
                tokio::time::sleep(tokio::time::Duration::from_secs(interval_secs)).await;
                tick_count += interval_secs;

                let _ = self.send_keepalive().await;

                if tick_count >= 1800 {
                    tick_count = 0;
                    info!("Refreshing periodic SIP registration...");
                    let _ = self.register(3600).await;
                }
            }
        })
    }

    /// Sends a SIP MESSAGE (RFC 3428) text message to target_number (generic SIP providers)
    pub async fn send_instant_message(&self, target_number: &str, content: &str) -> Result<()> {
        self.send_message_request(
            target_number,
            "text/plain; charset=utf-8",
            content.as_bytes().to_vec(),
            &[],
        )
        .await
    }

    /// Sends a Swyx chat message (`application/x-ippbxim+xml`), compatible with SwyxIt!/Swyx Messenger.
    pub async fn send_swyx_instant_message(
        &self,
        target_number: &str,
        content: &str,
        orig_user_id: Option<i32>,
        dest_user_id: Option<i32>,
    ) -> Result<()> {
        static IM_ID: AtomicU32 = AtomicU32::new(1);
        let id = IM_ID.fetch_add(1, Ordering::SeqCst) as i32;
        let im = super::ippbx_im::IpPbxIm::new_message(id, content);

        let mut headers: Vec<(String, String)> = Vec::new();
        headers.push(("X-IPPBXDestIP".into(), "0.0.0.0:0".into()));
        headers.push(("X-IPPBXOrigIP".into(), "0.0.0.0:0".into()));
        if let Some(uid) = dest_user_id {
            headers.push(("X-IPPBXDestUserID".into(), uid.to_string()));
        } else {
            warn!("Sending Swyx IM without X-IPPBXDestUserID; message routing may fail on PBX");
        }
        let site_id = self
            .swyx_context()
            .map(|c| c.site_id.max(1))
            .unwrap_or(1)
            .to_string();
        headers.push(("X-IPPBXDestSiteID".into(), site_id.clone()));
        if let Some(uid) = orig_user_id {
            headers.push(("X-IPPBXOrigUserID".into(), uid.to_string()));
        }
        headers.push(("X-IPPBXOrigSiteID".into(), site_id));

        self.send_message_request(
            target_number,
            super::ippbx_im::CONTENT_TYPE,
            im.to_xml().into_bytes(),
            &headers,
        )
        .await
    }

    /// Generic SIP MESSAGE sender incl. digest authentication
    async fn send_message_request(
        &self,
        target_number: &str,
        content_type: &str,
        body: Vec<u8>,
        extra_headers: &[(String, String)],
    ) -> Result<()> {
        let server_addr = self.server_addr();
        let advertised = self.advertised_addr();
        let own_display_name = self.swyx_context().and_then(|c| c.display_name);
        do_send_message_with_auth(
            &self.transport,
            server_addr,
            advertised,
            &self.config,
            &self.cseq,
            &self.pending_transactions,
            target_number,
            own_display_name.as_deref(),
            content_type,
            body,
            extra_headers,
        )
        .await
    }

    /// Publishes user presence via standard SIP PUBLISH (RFC 3903 / PIDF+XML)
    pub async fn publish_presence(&self, open: bool, note: &str) -> Result<()> {
        let uri = self.config.local_aor();
        let mut msg = SipMessage::new_request("PUBLISH", &uri);
        msg.set_header("Via", &self.via_header(&new_branch()));
        msg.set_header("Max-Forwards", "70");
        msg.set_header("From", &format!("<{}>;tag={:x}", uri, rand::random::<u32>()));
        msg.set_header("To", &format!("<{}>", uri));
        msg.set_header("Call-ID", &format!("pub-{}@{}", Uuid::new_v4(), self.config.local_ip));
        msg.set_header("CSeq", &format!("{} PUBLISH", self.next_cseq()));
        msg.set_header("Event", "presence");
        msg.set_header("Expires", "3600");
        msg.set_header("Content-Type", "application/pidf+xml");

        let basic = if open { "open" } else { "closed" };
        let pidf = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<presence xmlns="urn:ietf:params:xml:ns:pidf" entity="{uri}">
  <tuple id="deskphone">
    <status><basic>{basic}</basic></status>
    <note>{note}</note>
  </tuple>
</presence>"#
        );
        msg.body = pidf.into_bytes();
        self.send_message(&msg).await
    }

    /// Subscribes to standard SIP Message Waiting Indicator (RFC 3842 `Event: message-summary`).
    ///
    /// Returns `Ok(true)` if accepted, or `Ok(false)` if unsupported/rejected. Automatically
    /// disables MWI retries if the server answers 405/489/501.
    pub async fn subscribe_voicemail(&self) -> Result<bool> {
        self.subscribe_voicemail_with_expiry(3600).await
    }

    /// Subscribes (or unsubscribes when `expires == 0`) to RFC 3842 SIP MWI (`Event: message-summary`)
    /// with full Digest auth retry and `Min-Expires` handling.
    pub async fn subscribe_voicemail_with_expiry(&self, expires: u32) -> Result<bool> {
        if expires > 0 && !self.mwi_supported.load(Ordering::SeqCst) {
            return Ok(false);
        }

        let existing = self.mwi_subscription.lock().await.clone();
        if expires == 0 && existing.is_none() {
            return Ok(false);
        }

        let (call_id, local_tag, existing_remote_tag) = match existing {
            Some(s) => (s.call_id, s.local_tag, s.remote_tag),
            None => (
                format!("mwi-{}@{}", Uuid::new_v4().simple(), self.config.local_ip),
                new_tag(),
                None,
            ),
        };
        let target_uri = self.config.local_aor();

        match self
            .perform_subscribe(
                "message-summary",
                "application/simple-message-summary",
                &target_uri,
                call_id,
                local_tag,
                existing_remote_tag,
                expires,
            )
            .await?
        {
            SubscribeOutcome::Subscribed {
                state,
                granted_expires,
            } => {
                *self.mwi_subscription.lock().await = Some(state);
                info!(
                    "SIP MWI (Event: message-summary) subscribed for {} ({}s)",
                    target_uri, granted_expires
                );
                Ok(true)
            }
            SubscribeOutcome::Unsubscribed => {
                *self.mwi_subscription.lock().await = None;
                debug!("SIP MWI unsubscribed for {}", target_uri);
                Ok(true)
            }
            SubscribeOutcome::EventUnsupported(code) => {
                info!(
                    "SIP server does not support RFC 3842 MWI SUBSCRIBE (SIP {}) — relying on unsolicited NOTIFYs if sent",
                    code
                );
                self.mwi_supported.store(false, Ordering::SeqCst);
                *self.mwi_subscription.lock().await = None;
                Ok(false)
            }
            SubscribeOutcome::Rejected(code) => {
                if matches!(code, 403 | 404 | 480 | 481 | 603) {
                    debug!("SIP MWI SUBSCRIBE not available (SIP {})", code);
                    *self.mwi_subscription.lock().await = None;
                } else {
                    debug!("SIP MWI SUBSCRIBE returned SIP {}", code);
                }
                Ok(false)
            }
        }
    }

    /// Cleanly unsubscribes the active RFC 3842 SIP MWI subscription (`Expires: 0`).
    pub async fn unsubscribe_voicemail(&self) {
        let _ = self.subscribe_voicemail_with_expiry(0).await;
    }

    /// Refreshes the active MWI subscription past half lifetime (or re-subscribes on reconnect).
    async fn refresh_due_mwi_subscription(&self, force: bool) {
        if !self.mwi_supported.load(Ordering::SeqCst) {
            return;
        }
        let due_expires = {
            let mut guard = self.mwi_subscription.lock().await;
            match guard.as_mut() {
                Some(sub) => {
                    if force {
                        sub.remote_tag = None;
                        Some(sub.expires.max(300))
                    } else {
                        let half = Duration::from_secs(((sub.expires / 2) as u64).max(30));
                        if sub.last_refresh.elapsed() >= half {
                            Some(sub.expires.max(300))
                        } else {
                            None
                        }
                    }
                }
                None if force => Some(3600),
                None => None,
            }
        };
        if let Some(exp) = due_expires {
            let _ = self.subscribe_voicemail_with_expiry(exp).await;
        }
    }
}

/// Sends a SIP MESSAGE request with digest authentication (RFC 3428 / RFC 2617 / RFC 8760).
/// Used by both outgoing instant messages and incoming Swyx IM acknowledgements.
#[allow(clippy::too_many_arguments)]
pub async fn do_send_message_with_auth(
    transport: &SipTransport,
    server_addr: SocketAddr,
    advertised: SocketAddr,
    config: &SipConfig,
    cseq_gen: &AtomicU32,
    pending_transactions: &Mutex<HashMap<String, mpsc::Sender<SipMessage>>>,
    target_uri: &str,
    from_display_name: Option<&str>,
    content_type: &str,
    body: Vec<u8>,
    extra_headers: &[(String, String)],
) -> Result<()> {
    let call_id = format!("msg-{}@{}", Uuid::new_v4(), config.local_ip);
    let uri_user = config.uri_user();
    let realm_host = format_sip_host(&config.realm);
    let user_agent = config.user_agent();
    let is_swyx_guid_binding =
        super::ippbx_im::is_ippbx_im_content_type(content_type) && config.username.starts_with('{');

    let (to_uri, to_header) = if is_swyx_guid_binding {
        let binding_uri = format!("sip:{}@{}", uri_user, realm_host);
        let hdr = format!("<{}>", binding_uri);
        (binding_uri, hdr)
    } else {
        let u = if target_uri.starts_with("sip:") || target_uri.starts_with("sips:") {
            target_uri.to_string()
        } else {
            format!("sip:{}@{}", target_uri, realm_host)
        };
        let hdr = format!("<{}>", u);
        (u, hdr)
    };

    let from_header = match from_display_name
        .map(|s| s.trim().replace('"', ""))
        .filter(|s| !s.is_empty())
    {
        Some(name) => format!(
            "\"{}\" <sip:{}@{}>;tag={:x}",
            name,
            uri_user,
            realm_host,
            rand::random::<u32>()
        ),
        None => format!(
            "<sip:{}@{}>;tag={:x}",
            uri_user,
            realm_host,
            rand::random::<u32>()
        ),
    };

    let cseq = cseq_gen.fetch_add(1, Ordering::SeqCst);
    let (tx, mut rx) = mpsc::channel(16);
    {
        let mut pending = pending_transactions.lock().await;
        pending.insert(call_id.clone(), tx);
    }

    // 1. Send initial unauthenticated MESSAGE
    let mut msg1 = SipMessage::new_request("MESSAGE", &to_uri);
    msg1.set_header("Via", &config.via_for(advertised, &new_branch()));
    msg1.set_header("Max-Forwards", "70");
    msg1.set_header("From", &from_header);
    msg1.set_header("To", &to_header);
    msg1.set_header("Call-ID", &call_id);
    msg1.set_header("CSeq", &format!("{} MESSAGE", cseq));
    for (k, v) in extra_headers {
        msg1.set_header(k, v);
    }
    msg1.set_header("Content-Type", content_type);
    msg1.set_header("User-Agent", &user_agent);
    msg1.body = body.clone();

    let msg1_bytes = msg1.serialize();
    debug!(
        "Sending SIP MESSAGE to {}:\n{}",
        server_addr,
        String::from_utf8_lossy(&msg1_bytes)
    );
    transport.send_to(&msg1_bytes, server_addr).await?;

    // 2. Wait for final response (200/202, 401 or 407), skipping provisional 1xx
    let resp1 = loop {
        let m = match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            Ok(Some(m)) => m,
            _ => {
                let mut pending = pending_transactions.lock().await;
                pending.remove(&call_id);
                return Err(anyhow!("Timeout waiting for MESSAGE response"));
            }
        };
        if m.status_code().unwrap_or(0) >= 200 {
            break m;
        }
    };

    let code = resp1.status_code().unwrap_or(0);
    if code == 200 || code == 202 {
        let mut pending = pending_transactions.lock().await;
        pending.remove(&call_id);
        debug!("Instant message delivered to {}", to_uri);
        return Ok(());
    }

    if code != 401 && code != 407 {
        let mut pending = pending_transactions.lock().await;
        pending.remove(&call_id);
        return Err(anyhow!("Server rejected instant message with SIP {}", code));
    }

    // 3. Digest challenge authentication (MD5 or SHA-256)
    let auth_hdr = resp1
        .get_header("Proxy-Authenticate")
        .or_else(|| resp1.get_header("WWW-Authenticate"))
        .ok_or_else(|| anyhow!("Missing authenticate header in MESSAGE challenge"))?;

    let (h_name, h_val) = DigestAuth::authorize(
        auth_hdr,
        code == 407,
        config.auth_user(),
        &config.password,
        "MESSAGE",
        &to_uri,
    )
    .ok_or_else(|| anyhow!("Failed to parse challenge in MESSAGE"))?;

    // 4. Send authenticated MESSAGE
    let cseq2 = cseq_gen.fetch_add(1, Ordering::SeqCst);
    let mut msg2 = SipMessage::new_request("MESSAGE", &to_uri);
    msg2.set_header("Via", &config.via_for(advertised, &new_branch()));
    msg2.set_header("Max-Forwards", "70");
    msg2.set_header("From", &from_header);
    msg2.set_header("To", &to_header);
    msg2.set_header("Call-ID", &call_id);
    msg2.set_header("CSeq", &format!("{} MESSAGE", cseq2));
    msg2.set_header(&h_name, &h_val);
    for (k, v) in extra_headers {
        msg2.set_header(k, v);
    }
    msg2.set_header("Content-Type", content_type);
    msg2.set_header("User-Agent", &user_agent);
    msg2.body = body;

    let msg2_bytes = msg2.serialize();
    debug!(
        "Sending authenticated SIP MESSAGE to {}:\n{}",
        server_addr,
        String::from_utf8_lossy(&msg2_bytes)
    );
    transport.send_to(&msg2_bytes, server_addr).await?;

    let resp2 = match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
        Ok(Some(m)) => m,
        _ => {
            let mut pending = pending_transactions.lock().await;
            pending.remove(&call_id);
            return Err(anyhow!("Timeout waiting for authenticated MESSAGE response"));
        }
    };

    let mut pending = pending_transactions.lock().await;
    pending.remove(&call_id);

    let code2 = resp2.status_code().unwrap_or(0);
    if code2 == 200 || code2 == 202 {
        info!("Instant message delivered successfully to {}", to_uri);
        Ok(())
    } else {
        Err(anyhow!("Server rejected instant message with SIP {}", code2))
    }
}

/// Parses RFC 3842 `application/simple-message-summary` body
pub fn parse_mwi_summary(body: &str) -> (bool, u32, u32, Option<String>) {
    let mut waiting = false;
    let mut new_msgs = 0u32;
    let mut old_msgs = 0u32;
    let mut account = None;

    for line in body.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("messages-waiting:") {
            let val = trimmed["messages-waiting:".len()..].trim();
            waiting = val.eq_ignore_ascii_case("yes");
        } else if lower.starts_with("message-account:") {
            let val = trimmed["message-account:".len()..]
                .trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .trim()
                .to_string();
            if !val.is_empty() {
                account = Some(val);
            }
        } else if lower.starts_with("voice-message:") {
            let val = trimmed["voice-message:".len()..].trim();
            let counts_part = val.split_whitespace().next().unwrap_or("");
            let mut parts = counts_part.split('/');
            if let Some(n) = parts.next().and_then(|s| s.parse::<u32>().ok()) {
                new_msgs = n;
            }
            if let Some(o) = parts.next().and_then(|s| s.parse::<u32>().ok()) {
                old_msgs = o;
            }
        }
    }

    if new_msgs > 0 {
        waiting = true;
    }

    (waiting, new_msgs, old_msgs, account)
}

/// Filters out non-chat SIP control payloads (such as Swyx `application/x-ippbxcti+xml`
/// `<CtiPairingRelease/>`, CSTA XML, PIDF, dialog-info, or empty keepalives) after `IpPbxIM`
/// chat messages have already been handled.
pub(crate) fn is_non_chat_sip_message(content_type: &str, body_text: &str) -> bool {
    let trimmed = body_text.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return true;
    }

    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !media_type.is_empty() && media_type != "text/plain" && media_type != "text/html" {
        return true;
    }

    let lower_head = trimmed
        .chars()
        .take(64)
        .collect::<String>()
        .to_ascii_lowercase();
    lower_head.starts_with("<?xml")
        || lower_head.starts_with("<messages")
        || lower_head.starts_with("<cti")
}

impl ActiveCall {
    /// Sends an RFC 4733 DTMF tone sequence ('0'-'9', '*', '#') over the active call
    pub async fn send_dtmf(&self, digit: char) -> Result<()> {
        if let Some(ref rtp) = self.rtp_session {
            rtp.send_dtmf(digit).await
        } else {
            Err(anyhow!("No active RTP session for call {}", self.call_id))
        }
    }

    /// Sets microphone mute state on the call's RTP session
    pub fn set_muted(&self, muted: bool) {
        if let Some(ref rtp) = self.rtp_session {
            rtp.set_muted(muted);
        }
    }

    /// Returns true if the microphone is muted on the call's RTP session
    pub fn is_muted(&self) -> bool {
        self.rtp_session.as_ref().map(|r| r.is_muted()).unwrap_or(false)
    }

    /// Returns true if this call's media stream is encrypted with SRTP
    pub fn is_encrypted(&self) -> bool {
        self.rtp_session.as_ref().map(|r| r.is_encrypted()).unwrap_or(false)
    }

    /// Puts the call on hold using the provided SipClient
    pub async fn hold(&mut self, sip: &SipClient) -> Result<()> {
        sip.hold(self).await
    }

    /// Resumes the call from hold using the provided SipClient
    pub async fn unhold(&mut self, sip: &SipClient) -> Result<()> {
        sip.unhold(self).await
    }

    /// Transfers the call to another target using the provided SipClient
    pub async fn transfer(&mut self, sip: &SipClient, target: &str) -> Result<()> {
        sip.transfer(self, target).await
    }

    /// Performs an attended transfer connecting this call to target_call (RFC 3891)
    pub async fn attended_transfer(&mut self, sip: &SipClient, target_call: &ActiveCall) -> Result<()> {
        sip.attended_transfer(self, target_call).await
    }
}
