use std::sync::Arc;
use anyhow::{anyhow, Result};
use tokio::sync::RwLock;

use deskphone_core::engine::SoftphoneEngine;
pub use deskphone_core::events::SoftphoneEvent;
use deskphone_core::provider::asterisk::AsteriskProvider;
use deskphone_core::provider::generic_sip::GenericSipProvider;
use deskphone_core::provider::swyx::SwyxProvider;
use deskphone_core::provider::PbxProvider;
use deskphone_core::SipTransportKind;

use crate::swyx_bridge::{ProviderKind, SipTransportPref, SrtpPref, SwyxDataStore};

/// Complete SIP/PBX connection configuration passed from the UI to [`EngineBridge::connect`].
#[derive(Debug, Clone)]
pub struct ConnectionSettings {
    pub provider: ProviderKind,
    pub server: String,
    pub sip_port: u16,
    pub sip_realm: String,
    pub sip_transport: SipTransportPref,
    pub srtp_mode: SrtpPref,
    pub auth_username: String,
    pub outbound_proxy: String,
    pub stun_server: String,
    pub user: String,
    pub password: String,
}

impl ConnectionSettings {
    pub fn from_store(store: &SwyxDataStore) -> Self {
        Self {
            provider: store.provider,
            server: store.server_ip.clone(),
            sip_port: store.sip_port,
            sip_realm: store.sip_realm.clone(),
            sip_transport: store.sip_transport,
            srtp_mode: store.srtp_mode,
            auth_username: store.auth_username.clone(),
            outbound_proxy: store.outbound_proxy.clone(),
            stun_server: store.stun_server.clone(),
            user: store.user_name.clone(),
            password: store.password.clone(),
        }
    }
}

#[allow(dead_code)]
#[derive(Clone)]
pub struct EngineBridge {
    engine: Arc<RwLock<Option<Arc<SoftphoneEngine>>>>,
    active_provider: Arc<RwLock<ProviderKind>>,
    runtime: Arc<tokio::runtime::Runtime>,
}

/// Parses a user-entered server field such as `fritz.box`, `sip:sipgate.de:5060`,
/// `sips:tel.t-online.de:5061`, `[2001:db8::1]:5061`, or `192.168.1.10:5062`
/// into `(host, effective_port)`.
pub fn parse_server_host_and_port(raw: &str, configured_port: u16) -> (String, u16) {
    let (host, port, _, _) = parse_server_spec(raw, configured_port);
    (host, port)
}

/// Detailed parser returning `(clean_host, effective_port, explicit_sips_scheme, explicit_port_in_raw)`.
fn parse_server_spec(raw: &str, configured_port: u16) -> (String, u16, bool, bool) {
    let trimmed = raw.trim();
    let is_sips = trimmed.starts_with("sips:");
    let fallback_port = if configured_port == 0 {
        if is_sips { 5061 } else { 5060 }
    } else {
        configured_port
    };
    let no_scheme = trimmed
        .strip_prefix("sips:")
        .or_else(|| trimmed.strip_prefix("sip:"))
        .or_else(|| trimmed.strip_prefix("https://"))
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let host_part = no_scheme
        .split('/')
        .next()
        .unwrap_or(no_scheme)
        .split(';')
        .next()
        .unwrap_or(no_scheme)
        .trim();

    // Bracketed IPv6: `[::1]:5061` or `[::1]`
    if let Some(rest) = host_part.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let v6 = rest[..end].trim().to_string();
            let after = &rest[end + 1..];
            if let Some(p_str) = after.strip_prefix(':') {
                if let Ok(parsed_port) = p_str.parse::<u16>() {
                    if parsed_port > 0 {
                        return (v6, parsed_port, is_sips, true);
                    }
                }
            }
            return (v6, fallback_port, is_sips, false);
        }
    }

    if let Some((h, p_str)) = host_part.rsplit_once(':') {
        if !h.is_empty() && !h.contains(':') {
            if let Ok(parsed_port) = p_str.parse::<u16>() {
                if parsed_port > 0 {
                    return (h.trim().to_string(), parsed_port, is_sips, true);
                }
            }
        }
    }
    (host_part.to_string(), fallback_port, is_sips, false)
}

/// Resolves effective `(SipTransportKind, port, optional_srv_proxy)` honoring user transport
/// preferences, `sips:` URIs, and RFC 3263 DNS SRV records (`_sips._tcp`, `_sip._tcp`, `_sip._udp`).
async fn resolve_transport_and_srv(
    resolved_kind: ProviderKind,
    server: &str,
    port: u16,
    pref: SipTransportPref,
    explicit_sips: bool,
    explicit_port_in_raw: bool,
    manual_proxy: &str,
) -> (SipTransportKind, u16, Option<String>) {
    use deskphone_core::provider::dns::lookup_srv;
    use deskphone_core::provider::network::{format_host_port, is_ip_literal};
    use std::time::Duration;

    let manual_proxy_opt = {
        let trimmed = manual_proxy.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    };

    // Determine desired transport before SRV lookup
    let initial_pref = if explicit_sips && pref == SipTransportPref::Auto {
        SipTransportPref::Tls
    } else {
        pref
    };

    // SwyxWare uses UDP 5060 by default unless TLS/TCP is explicitly chosen
    if resolved_kind == ProviderKind::Swyx && initial_pref == SipTransportPref::Auto {
        if port == 5061 {
            return (SipTransportKind::Tls, 5061, manual_proxy_opt);
        }
        return (SipTransportKind::Udp, port, manual_proxy_opt);
    }

    let can_query_srv = manual_proxy_opt.is_none()
        && !is_ip_literal(server)
        && !explicit_port_in_raw
        && (port == 5060 || port == 5061);

    let srv_timeout = Duration::from_millis(1200);

    match initial_pref {
        SipTransportPref::Tls => {
            let eff_port = if port == 5060 && !explicit_port_in_raw { 5061 } else { port };
            if can_query_srv {
                let q = format!("_sips._tcp.{}", server);
                if let Some(rec) = lookup_srv(&q, srv_timeout).await.into_iter().next() {
                    println!(
                        "[Deskphone] DNS SRV {} -> {}:{} (TLS)",
                        q, rec.target, rec.port
                    );
                    return (
                        SipTransportKind::Tls,
                        rec.port,
                        Some(format_host_port(&rec.target, rec.port)),
                    );
                }
            }
            (SipTransportKind::Tls, eff_port, manual_proxy_opt)
        }
        SipTransportPref::Tcp => {
            if can_query_srv {
                let q = format!("_sip._tcp.{}", server);
                if let Some(rec) = lookup_srv(&q, srv_timeout).await.into_iter().next() {
                    println!(
                        "[Deskphone] DNS SRV {} -> {}:{} (TCP)",
                        q, rec.target, rec.port
                    );
                    return (
                        SipTransportKind::Tcp,
                        rec.port,
                        Some(format_host_port(&rec.target, rec.port)),
                    );
                }
            }
            (SipTransportKind::Tcp, port, manual_proxy_opt)
        }
        SipTransportPref::Udp => {
            if can_query_srv {
                let q = format!("_sip._udp.{}", server);
                if let Some(rec) = lookup_srv(&q, srv_timeout).await.into_iter().next() {
                    println!(
                        "[Deskphone] DNS SRV {} -> {}:{} (UDP)",
                        q, rec.target, rec.port
                    );
                    return (
                        SipTransportKind::Udp,
                        rec.port,
                        Some(format_host_port(&rec.target, rec.port)),
                    );
                }
            }
            (SipTransportKind::Udp, port, manual_proxy_opt)
        }
        SipTransportPref::Auto => {
            if port == 5061 {
                return (SipTransportKind::Tls, 5061, manual_proxy_opt);
            }
            if can_query_srv {
                // RFC 3263 preference order: SIPS/TLS -> SIP/TCP -> SIP/UDP
                let q_sips = format!("_sips._tcp.{}", server);
                let q_tcp = format!("_sip._tcp.{}", server);
                let q_udp = format!("_sip._udp.{}", server);
                let (sips_srv, tcp_srv, udp_srv) = tokio::join!(
                    lookup_srv(&q_sips, srv_timeout),
                    lookup_srv(&q_tcp, srv_timeout),
                    lookup_srv(&q_udp, srv_timeout),
                );
                if let Some(rec) = sips_srv.into_iter().next() {
                    println!(
                        "[Deskphone] Auto DNS SRV _sips._tcp.{} -> {}:{} (TLS)",
                        server, rec.target, rec.port
                    );
                    return (
                        SipTransportKind::Tls,
                        rec.port,
                        Some(format_host_port(&rec.target, rec.port)),
                    );
                }
                if let Some(rec) = tcp_srv.into_iter().next() {
                    println!(
                        "[Deskphone] Auto DNS SRV _sip._tcp.{} -> {}:{} (TCP)",
                        server, rec.target, rec.port
                    );
                    return (
                        SipTransportKind::Tcp,
                        rec.port,
                        Some(format_host_port(&rec.target, rec.port)),
                    );
                }
                if let Some(rec) = udp_srv.into_iter().next() {
                    println!(
                        "[Deskphone] Auto DNS SRV _sip._udp.{} -> {}:{} (UDP)",
                        server, rec.target, rec.port
                    );
                    return (
                        SipTransportKind::Udp,
                        rec.port,
                        Some(format_host_port(&rec.target, rec.port)),
                    );
                }
            }
            (SipTransportKind::Udp, port, manual_proxy_opt)
        }
    }
}

/// Probes well-known PBX management ports in parallel (fast 600 ms timeout) to
/// automatically identify SwyxWare (REST 9100 / CDS 8094) or Asterisk (AMI 5038),
/// falling back cleanly to Standard SIP (`GenericSip`).
pub async fn detect_provider_kind(server: &str) -> ProviderKind {
    use deskphone_core::provider::network::check_tcp_port;
    let (swyx_rest, swyx_cds, asterisk_ami) = tokio::join!(
        check_tcp_port(server, 9100, 600),
        check_tcp_port(server, 8094, 600),
        check_tcp_port(server, 5038, 600),
    );
    if swyx_rest || swyx_cds {
        ProviderKind::Swyx
    } else if asterisk_ami {
        ProviderKind::Asterisk
    } else {
        ProviderKind::GenericSip
    }
}

#[allow(dead_code)]
impl EngineBridge {
    pub fn new() -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        Ok(Self {
            engine: Arc::new(RwLock::new(None)),
            active_provider: Arc::new(RwLock::new(ProviderKind::Auto)),
            runtime: Arc::new(runtime),
        })
    }

    pub fn runtime(&self) -> &Arc<tokio::runtime::Runtime> {
        &self.runtime
    }

    pub fn resolved_provider(&self) -> ProviderKind {
        self.active_provider
            .try_read()
            .map(|g| *g)
            .unwrap_or(ProviderKind::Auto)
    }

    pub fn capabilities(&self) -> crate::swyx_bridge::ProviderCapabilities {
        self.resolved_provider().capabilities()
    }

    pub fn set_audio_devices(output_id: &str, input_id: &str) {
        deskphone_core::rtp::AudioDeviceManager::set_preferred_devices(output_id, input_id);
    }

    /// Loads GNOME Contacts / GNOME Online Accounts contacts read-only from Evolution Data Server.
    pub async fn fetch_gnome_contacts(&self) -> Vec<crate::models::Contact> {
        let (tx, rx) = async_channel::bounded(1);
        self.runtime.spawn(async move {
            let list = crate::gnome_contacts::fetch_eds_contacts().await;
            let _ = tx.send(list).await;
        });
        rx.recv().await.unwrap_or_default()
    }

    /// Asynchronously connects and registers the SoftphoneEngine with the chosen SIP/PBX server
    pub fn connect(
        &self,
        settings: ConnectionSettings,
        event_sender: async_channel::Sender<SoftphoneEvent>,
    ) {
        let engine_lock = self.engine.clone();
        let active_provider_lock = self.active_provider.clone();
        let (clean_server, effective_port, explicit_sips, explicit_port_in_raw) =
            parse_server_spec(&settings.server, settings.sip_port);

        self.runtime.spawn(async move {
            // Cleanly shut down any existing engine before reconnecting
            let previous = {
                let mut lock = engine_lock.write().await;
                lock.take()
            };
            if let Some(old_engine) = previous {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    old_engine.shutdown(),
                )
                .await;
            }

            if clean_server.is_empty() || settings.user.is_empty() {
                let _ = event_sender
                    .send(SoftphoneEvent::RegistrationState {
                        registered: false,
                        account: String::new(),
                        realm: String::new(),
                        message: crate::i18n::tr(
                            "Please enter server and username in Preferences.",
                        ),
                    })
                    .await;
                return;
            }

            let resolved_kind = match settings.provider {
                ProviderKind::Auto => {
                    let detected = detect_provider_kind(&clean_server).await;
                    println!(
                        "[Deskphone] Auto-detected provider for {}: {:?}",
                        clean_server, detected
                    );
                    detected
                }
                explicit => explicit,
            };
            *active_provider_lock.write().await = resolved_kind;

            let (resolved_transport, resolved_port, resolved_proxy) = resolve_transport_and_srv(
                resolved_kind,
                &clean_server,
                effective_port,
                settings.sip_transport,
                explicit_sips,
                explicit_port_in_raw,
                &settings.outbound_proxy,
            )
            .await;
            let srtp_mode = settings.srtp_mode.to_core();

            let provider: Box<dyn PbxProvider> = match resolved_kind {
                ProviderKind::Swyx => {
                    let mut p = SwyxProvider::new(&clean_server, &settings.user, &settings.password)
                        .with_sip_transport(resolved_transport)
                        .with_srtp(srtp_mode);
                    p.sip_port = resolved_port;
                    if !settings.stun_server.trim().is_empty() {
                        p = p.with_stun_server(&settings.stun_server);
                    }
                    Box::new(p)
                }
                ProviderKind::GenericSip | ProviderKind::Auto => {
                    let mut p =
                        GenericSipProvider::new(&clean_server, &settings.user, &settings.password)
                            .with_port(resolved_port)
                            .with_transport(resolved_transport)
                            .with_srtp(srtp_mode);
                    if !settings.sip_realm.trim().is_empty() {
                        p = p.with_realm(settings.sip_realm.trim());
                    }
                    if !settings.auth_username.trim().is_empty() {
                        p = p.with_auth_username(&settings.auth_username);
                    }
                    if let Some(ref px) = resolved_proxy {
                        p = p.with_outbound_proxy(px);
                    }
                    if !settings.stun_server.trim().is_empty() {
                        p = p.with_stun_server(&settings.stun_server);
                    }
                    Box::new(p)
                }
                ProviderKind::Asterisk => {
                    let mut p =
                        AsteriskProvider::new(&clean_server, &settings.user, &settings.password)
                            .with_transport(resolved_transport)
                            .with_srtp(srtp_mode);
                    p.sip_port = resolved_port;
                    if !settings.auth_username.trim().is_empty() {
                        p = p.with_auth_username(&settings.auth_username);
                    }
                    if let Some(ref px) = resolved_proxy {
                        p = p.with_outbound_proxy(px);
                    }
                    if !settings.stun_server.trim().is_empty() {
                        p = p.with_stun_server(&settings.stun_server);
                    }
                    Box::new(p)
                }
            };

            let engine = Arc::new(SoftphoneEngine::new(provider));
            let mut sub = engine.subscribe();

            // Forward all SoftphoneEngine events to the GTK event channel
            let fwd_sender = event_sender.clone();
            tokio::spawn(async move {
                while let Ok(ev) = sub.recv().await {
                    let _ = fwd_sender.send(ev).await;
                }
            });

            // Detect matching IPv4 or IPv6 local address toward the actual connection target
            let (route_host, route_port) = match resolved_proxy.as_deref() {
                Some(px) => parse_server_host_and_port(px, resolved_port),
                None => (clean_server.clone(), resolved_port),
            };
            let local_ip =
                deskphone_core::provider::network::get_local_ip_for(&route_host, route_port);
            let mut local_sip_port = 50600;
            for p in 50600..50650 {
                let candidate = deskphone_core::provider::network::format_host_port(&local_ip, p);
                if std::net::UdpSocket::bind(&candidate).is_ok() {
                    local_sip_port = p;
                    break;
                }
            }

            let _ = event_sender
                .send(SoftphoneEvent::RegistrationState {
                    registered: false,
                    account: settings.user.clone(),
                    realm: clean_server.clone(),
                    message: crate::i18n::trf(
                        "Connecting to {server}…",
                        &[("server", &clean_server)],
                    ),
                })
                .await;

            match engine.start(&local_ip, local_sip_port).await {
                Ok(_) => {
                    println!(
                        "[Deskphone] SoftphoneEngine ({:?}, {:?}) registered at {}",
                        resolved_kind, resolved_transport, clean_server
                    );
                    let mut lock = engine_lock.write().await;
                    *lock = Some(engine);
                }
                Err(e) => {
                    eprintln!("[Deskphone] Engine registration failed: {}", e);
                    let err_s = e.to_string();
                    let _ = event_sender
                        .send(SoftphoneEvent::RegistrationState {
                            registered: false,
                            account: settings.user,
                            realm: clean_server,
                            message: crate::i18n::trf(
                                "Connection error: {error}",
                                &[("error", &err_s)],
                            ),
                        })
                        .await;
                }
            }
        });
    }

    /// Generates a new Call-ID for an outgoing call before dialing so UI state and engine
    /// events can be correlated cleanly.
    pub fn new_call_id() -> String {
        deskphone_core::sip::client::generate_call_id()
    }

    /// Starts an outgoing call in the background and returns immediately.
    /// Ringing / Connected / Ended (incl. failure reason) arrive as `SoftphoneEvent`s with the
    /// same `call_id`. Calling `hangup(call_id)` while ringing cancels the attempt.
    pub async fn dial(&self, call_id: &str, number: &str) -> Result<String> {
        let engine = {
            let lock = self.engine.read().await;
            lock.clone()
        }
        .ok_or_else(|| anyhow!("Softphone engine not connected"))?;

        let cid = call_id.to_string();
        let num = number.to_string();
        self.runtime.spawn(async move {
            if let Err(e) = engine.dial_with_id(&cid, &num).await {
                eprintln!("[Deskphone] Call to {} failed: {}", num, e);
            }
        });
        Ok(call_id.to_string())
    }

    pub async fn pickup_call(&self, extension: &str, prefix: &str) -> Result<String> {
        let dial_str = crate::models::format_pickup_number(prefix, extension);
        let cid = Self::new_call_id();
        self.dial(&cid, &dial_str).await
    }

    /// Ends active calls and removes the SIP registration on application exit so the PBX stops
    /// routing incoming calls to this client.
    pub fn shutdown_blocking(&self) {
        let engine = self.engine.clone();
        self.runtime.block_on(async move {
            let e = engine.read().await.clone();
            if let Some(e) = e {
                let _ = tokio::time::timeout(std::time::Duration::from_secs(3), e.shutdown()).await;
            }
        });
    }

    pub async fn hangup(&self, call_id: &str) -> Result<()> {
        let engine = self.engine.clone();
        let cid = call_id.to_string();
        self.runtime.spawn(async move {
            let lock = engine.read().await;
            if let Some(ref e) = *lock {
                e.hangup(&cid).await
            } else {
                Ok(())
            }
        }).await?
    }

    pub async fn answer(&self, call_id: &str) -> Result<()> {
        let engine = self.engine.clone();
        let cid = call_id.to_string();
        self.runtime.spawn(async move {
            let lock = engine.read().await;
            if let Some(ref e) = *lock {
                e.answer(&cid).await
            } else {
                Err(anyhow!("Softphone engine not connected"))
            }
        }).await?
    }

    pub async fn reject(&self, call_id: &str, code: u16) -> Result<()> {
        let engine = self.engine.clone();
        let cid = call_id.to_string();
        self.runtime.spawn(async move {
            let lock = engine.read().await;
            if let Some(ref e) = *lock {
                e.reject(&cid, code).await
            } else {
                Ok(())
            }
        }).await?
    }

    pub async fn hold(&self, call_id: &str) -> Result<()> {
        let engine = self.engine.clone();
        let cid = call_id.to_string();
        self.runtime.spawn(async move {
            let lock = engine.read().await;
            if let Some(ref e) = *lock {
                e.hold(&cid).await
            } else {
                Err(anyhow!("Softphone engine not connected"))
            }
        }).await?
    }

    pub async fn unhold(&self, call_id: &str) -> Result<()> {
        let engine = self.engine.clone();
        let cid = call_id.to_string();
        self.runtime.spawn(async move {
            let lock = engine.read().await;
            if let Some(ref e) = *lock {
                e.unhold(&cid).await
            } else {
                Err(anyhow!("Softphone engine not connected"))
            }
        }).await?
    }

    pub async fn send_dtmf(&self, call_id: &str, digit: char) -> Result<()> {
        let lock = self.engine.read().await;
        if let Some(ref engine) = *lock {
            engine.send_dtmf(call_id, digit).await
        } else {
            // Log as success when offline so mock/UI interaction keeps working
            println!("[Deskphone Mock] Simulated DTMF tone '{}' for call '{}'", digit, call_id);
            Ok(())
        }
    }

    pub async fn set_mute(&self, muted: bool) {
        let lock = self.engine.read().await;
        if let Some(ref engine) = *lock {
            engine.set_mute(muted).await;
        }
    }

    pub async fn set_dnd(&self, enabled: bool) {
        let lock = self.engine.read().await;
        if let Some(ref engine) = *lock {
            engine.set_dnd(enabled);
        }
    }

    pub fn set_user_presence(
        &self,
        presence: crate::models::PresenceState,
        status_text: String,
    ) {
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let status = match presence {
                crate::models::PresenceState::Available => {
                    deskphone_core::cds::PresenceStatus::Available
                }
                crate::models::PresenceState::Away => deskphone_core::cds::PresenceStatus::Away,
                crate::models::PresenceState::Busy | crate::models::PresenceState::Ringing => {
                    deskphone_core::cds::PresenceStatus::DoNotDisturb
                }
                crate::models::PresenceState::LoggedOut => {
                    deskphone_core::cds::PresenceStatus::Offline
                }
            };
            let lock = engine.read().await;
            if let Some(ref e) = *lock {
                let _ = e.set_user_presence(status, status_text.trim()).await;
            }
        });
    }

    pub fn set_call_forwarding(&self, enabled: bool, target: String) {
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let lock = engine.read().await;
            if let Some(ref e) = *lock {
                let _ = e.set_call_forwarding(enabled, &target).await;
            }
        });
    }

    pub async fn fetch_call_forwarding(&self) -> Result<Option<(bool, String)>> {
        let engine = self.engine.clone();
        self.runtime
            .spawn(async move {
                let lock = engine.read().await;
                if let Some(ref e) = *lock {
                    e.get_call_forwarding().await
                } else {
                    Ok(None)
                }
            })
            .await?
    }

    /// Synchronizes standard SIP RFC 4235 BLF (`Event: dialog`) subscriptions for speed-dial extensions
    pub fn sync_blf_subscriptions(&self, targets: Vec<String>) {
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let lock = engine.read().await;
            if let Some(ref e) = *lock {
                let _ = e.sync_blf_subscriptions(&targets).await;
            }
        });
    }

    pub async fn fetch_voicemails(&self) -> Result<Vec<deskphone_core::cds::VoiceMessageEntry>> {
        let engine = self.engine.clone();
        self.runtime
            .spawn(async move {
                let lock = engine.read().await;
                if let Some(ref e) = *lock {
                    e.get_voicemails().await
                } else {
                    Ok(Vec::new())
                }
            })
            .await?
    }

    pub fn list_output_devices() -> Vec<deskphone_core::rtp::AudioDeviceInfo> {
        deskphone_core::rtp::AudioDeviceManager::list_output_devices()
    }

    pub fn list_input_devices() -> Vec<deskphone_core::rtp::AudioDeviceInfo> {
        deskphone_core::rtp::AudioDeviceManager::list_input_devices()
    }

    pub async fn transfer(&self, call_id: &str, target: &str) -> Result<()> {
        let engine = self.engine.clone();
        let cid = call_id.to_string();
        let tgt = target.to_string();
        self.runtime
            .spawn(async move {
                let lock = engine.read().await;
                if let Some(ref e) = *lock {
                    e.transfer(&cid, &tgt).await
                } else {
                    println!(
                        "[Deskphone Mock] Simulated transfer for '{}' to '{}'",
                        cid, tgt
                    );
                    Ok(())
                }
            })
            .await?
    }

    pub async fn attended_transfer(&self, call_id_1: &str, call_id_2: &str) -> Result<()> {
        let engine = self.engine.clone();
        let cid1 = call_id_1.to_string();
        let cid2 = call_id_2.to_string();
        self.runtime
            .spawn(async move {
                let lock = engine.read().await;
                if let Some(ref e) = *lock {
                    e.attended_transfer(&cid1, &cid2).await
                } else {
                    println!(
                        "[Deskphone Mock] Simulated attended transfer between '{}' and '{}'",
                        cid1, cid2
                    );
                    Ok(())
                }
            })
            .await?
    }

    /// Sends a Swyx instant message (SIP MESSAGE / RFC 3428) to a target extension
    pub async fn send_chat_message(&self, target: &str, message: &str) -> Result<()> {
        let engine = self.engine.clone();
        let tgt = target.to_string();
        let msg = message.to_string();
        self.runtime
            .spawn(async move {
                let lock = engine.read().await;
                if let Some(ref e) = *lock {
                    e.send_chat_message(&tgt, &msg).await
                } else {
                    Err(anyhow!("Softphone engine not connected"))
                }
            })
            .await?
    }

    pub async fn fetch_phonebook(&self) -> Result<Vec<crate::models::Contact>> {
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let lock = engine.read().await;
            if let Some(ref e) = *lock {
                let entries = e.get_phonebook().await?;
                let contacts = entries
                    .into_iter()
                    .enumerate()
                    .map(|(i, entry)| {
                        let presence = if let Some(code) = entry.presence_status {
                            crate::models::PresenceState::from_swyx_user_state(code as i64)
                        } else {
                            crate::models::PresenceState::LoggedOut
                        };
                        let ext = entry.extension.unwrap_or_default();
                        let phone = if !entry.number.is_empty() {
                            entry.number
                        } else if !ext.is_empty() {
                            ext.clone()
                        } else {
                            String::new()
                        };
                        crate::models::Contact {
                            id: entry.id.unwrap_or_else(|| format!("pb-idx-{}", i)),
                            name: entry.name,
                            extension: ext,
                            department: entry
                                .department
                                .unwrap_or_else(|| crate::i18n::tr("Internal")),
                            presence,
                            phone,
                            extra_phones: Vec::new(),
                            status_text: entry.status_text,
                            forwarding_enabled: entry.forwarding_enabled,
                            avatar_file_id: entry.avatar_file_id,
                            swyx_state_code: entry.presence_status.map(i64::from),
                        }
                    })
                    .collect();
                Ok(contacts)
            } else {
                Ok(Vec::new())
            }
        }).await?
    }

    pub async fn fetch_avatar_bytes(&self, file_id: &str) -> Result<Option<Vec<u8>>> {
        let engine = self.engine.clone();
        let fid = file_id.to_string();
        self.runtime
            .spawn(async move {
                let lock = engine.read().await;
                if let Some(ref e) = *lock {
                    e.download_avatar(&fid).await
                } else {
                    Ok(None)
                }
            })
            .await?
    }

    pub async fn fetch_own_avatar_bytes(&self) -> Result<Option<Vec<u8>>> {
        let engine = self.engine.clone();
        self.runtime
            .spawn(async move {
                let lock = engine.read().await;
                if let Some(ref e) = *lock {
                    e.get_own_avatar().await
                } else {
                    Ok(None)
                }
            })
            .await?
    }

    pub async fn upload_own_avatar_bytes(&self, image_bytes: Vec<u8>) -> Result<String> {
        let engine = self.engine.clone();
        self.runtime
            .spawn(async move {
                let lock = engine.read().await;
                if let Some(ref e) = *lock {
                    e.upload_own_avatar(image_bytes).await
                } else {
                    Err(anyhow!("Softphone engine not connected"))
                }
            })
            .await?
    }

    pub async fn delete_own_avatar(&self) -> Result<()> {
        let engine = self.engine.clone();
        self.runtime
            .spawn(async move {
                let lock = engine.read().await;
                if let Some(ref e) = *lock {
                    e.delete_own_avatar().await
                } else {
                    Err(anyhow!("Softphone engine not connected"))
                }
            })
            .await?
    }

    pub async fn fetch_journal(&self) -> Result<Vec<crate::models::CallJournalEntry>> {
        let engine = self.engine.clone();
        self.runtime.spawn(async move {
            let lock = engine.read().await;
            if let Some(ref e) = *lock {
                let entries = e.get_call_journal().await?;
                let journal = entries
                    .into_iter()
                    .map(|e| {
                        let dir = match e.direction {
                            deskphone_core::cds::CallDirection::Inbound => {
                                if e.was_connected {
                                    crate::models::CallDirection::Incoming
                                } else {
                                    crate::models::CallDirection::Missed
                                }
                            }
                            deskphone_core::cds::CallDirection::Outbound => {
                                crate::models::CallDirection::Outgoing
                            }
                            _ => crate::models::CallDirection::Missed,
                        };
                        let duration = format!("{:02}:{:02}", e.duration_seconds / 60, e.duration_seconds % 60);
                        let timestamp = parse_ms_timestamp(&e.timestamp)
                            .and_then(chrono::DateTime::from_timestamp_millis)
                            .map(|dt| dt.with_timezone(&chrono::Local))
                            .unwrap_or_else(chrono::Local::now);

                        crate::models::CallJournalEntry {
                            id: format!("core-j-{}", e.id),
                            direction: dir,
                            name: e.caller_name.unwrap_or_else(|| e.caller_number.clone()),
                            number: e.caller_number,
                            called_target: e.called_number,
                            timestamp,
                            connected_with: String::new(),
                            duration,
                        }
                    })
                    .collect();
                Ok(journal)
            } else {
                Ok(Vec::new())
            }
        }).await?
    }
}

/// Translates known canonical English core error messages via gettext for UI display.
pub fn localize_error_message(msg: &str) -> String {
    use crate::i18n::tr;
    match msg {
        "Number not found (404)" => tr("Number not found (404)"),
        "Recipient unavailable (480)" => tr("Recipient unavailable (480)"),
        "Line busy (486)" => tr("Line busy (486)"),
        "Call canceled" => tr("Call canceled"),
        "No answer (408)" => tr("No answer (408)"),
        "No answer (timeout)" => tr("No answer (timeout)"),
        "Call rejected by server (403)" => tr("Call rejected by server (403)"),
        "No common audio codec or media profile (488)" => {
            tr("No common audio codec or media profile (488)")
        }
        "Call declined (603)" => tr("Call declined (603)"),
        "SIP server authentication failed" => tr("SIP server authentication failed"),
        "Incomplete number (484)" => tr("Incomplete number (484)"),
        "Phone system unavailable (503)" => tr("Phone system unavailable (503)"),
        "No phone number provided" => tr("No phone number provided"),
        "No response from SIP server (timeout)" => tr("No response from SIP server (timeout)"),
        "Remote peer does not support SRTP encryption" => {
            tr("Remote peer does not support SRTP encryption")
        }
        "Call setup failed" => tr("Call setup failed"),
        "Call no longer active (already ended or answered elsewhere)" => {
            tr("Call no longer active (already ended or answered elsewhere)")
        }
        "No common audio codec (Opus / G.722 / G.711 not offered)" => {
            tr("No common audio codec (Opus / G.722 / G.711 not offered)")
        }
        "SRTP media encryption mismatch with remote peer (488)" => {
            tr("SRTP media encryption mismatch with remote peer (488)")
        }
        "Not registered with the phone system (SIP) - please check connection" => {
            tr("Not registered with the phone system (SIP) - please check connection")
        }
        "Avatar upload requires the Swyx REST API" => {
            tr("Avatar upload requires the Swyx REST API")
        }
        "Avatar removal requires the Swyx REST API" => {
            tr("Avatar removal requires the Swyx REST API")
        }
        "Softphone engine not connected" => tr("Softphone engine not connected"),
        _ => msg.to_string(),
    }
}

fn parse_ms_timestamp(s: &str) -> Option<i64> {
    let stripped = s.trim_start_matches("/Date(").trim_end_matches(")/");
    let digits: String = stripped.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<i64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_engine_bridge_initialization_and_dtmf() {
        let bridge = EngineBridge::new().expect("Failed to create EngineBridge");
        bridge.runtime().block_on(async {
            // send_dtmf in offline/mock mode succeeds without panic
            let res = bridge.send_dtmf("test-call-1", '1').await;
            assert!(res.is_ok());

            let res_star = bridge.send_dtmf("test-call-1", '*').await;
            assert!(res_star.is_ok());

            let res_hash = bridge.send_dtmf("test-call-1", '#').await;
            assert!(res_hash.is_ok());

            // transfer in offline/mock mode succeeds
            let res_trans = bridge.transfer("test-call-1", "102").await;
            assert!(res_trans.is_ok());

            // mute and dnd work without panic
            bridge.set_mute(true).await;
            bridge.set_mute(false).await;
            bridge.set_dnd(true).await;
            bridge.set_dnd(false).await;

            // send_chat_message returns clean Err when engine is not connected
            let res_chat = bridge.send_chat_message("101", "Hello via SIP MESSAGE").await;
            assert!(res_chat.is_err());
        });
    }
}
