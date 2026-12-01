use std::collections::HashMap;
use std::net::IpAddr;
use anyhow::{anyhow, Result};

use crate::provider::network::strip_ipv6_brackets;
use crate::rtp::codec::AudioCodec;
use crate::rtp::opus::{is_opus_available, DEFAULT_OPUS_PT};
use crate::rtp::srtp::SdesCryptoAttribute;

/// Static RTP payload types always supported in pure Rust (G.722 = 9, G.711 A-law = 8, µ-law = 0).
/// Opus (dynamic PT 111 by default) is additionally offered and accepted whenever `libopus` is loaded.
pub const SUPPORTED_AUDIO_PTS: [u8; 3] = [9, 8, 0];

/// Default dynamic payload type for RFC 4733 telephone-events (8 kHz clock: G.722 & G.711)
pub const DEFAULT_DTMF_PT: u8 = 101;
/// Secondary dynamic payload type for RFC 4733 telephone-events (48 kHz clock: Opus)
pub const DEFAULT_DTMF_48K_PT: u8 = 102;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaDirection {
    SendRecv,
    SendOnly,
    RecvOnly,
    Inactive,
}

impl MediaDirection {
    pub fn as_str(&self) -> &'static str {
        match self {
            MediaDirection::SendRecv => "sendrecv",
            MediaDirection::SendOnly => "sendonly",
            MediaDirection::RecvOnly => "recvonly",
            MediaDirection::Inactive => "inactive",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.to_lowercase().trim() {
            "sendonly" => MediaDirection::SendOnly,
            "recvonly" => MediaDirection::RecvOnly,
            "inactive" => MediaDirection::Inactive,
            _ => MediaDirection::SendRecv,
        }
    }

    /// Direction to use in an SDP answer for the given offered direction (RFC 3264 §6.1)
    pub fn answer_for(offer: MediaDirection) -> Self {
        match offer {
            MediaDirection::SendOnly => MediaDirection::RecvOnly,
            MediaDirection::RecvOnly => MediaDirection::SendOnly,
            MediaDirection::Inactive => MediaDirection::Inactive,
            MediaDirection::SendRecv => MediaDirection::SendRecv,
        }
    }
}

/// Returns `("IP6", bare_ip)` for IPv6 addresses or `("IP4", bare_ip)` for IPv4 addresses.
fn sdp_addr_type_and_ip(ip: &str) -> (&'static str, &str) {
    let bare = strip_ipv6_brackets(ip);
    if bare.parse::<std::net::Ipv6Addr>().is_ok() {
        ("IP6", bare)
    } else {
        ("IP4", bare)
    }
}

#[derive(Debug, Clone)]
pub struct SdpSession {
    pub remote_ip: Option<IpAddr>,
    pub remote_port: Option<u16>,
    /// Best mutually supported audio codec (Opus > G.722 > G.711 A-law/µ-law)
    pub selected_codec: AudioCodec,
    /// Wire payload type of `selected_codec` (111/dynamic = Opus, 9 = G.722, 8 = PCMA, 0 = PCMU)
    pub selected_payload_type: u8,
    pub direction: MediaDirection,
    /// Negotiated RFC 4733 telephone-event payload type (if offered)
    pub dtmf_payload_type: Option<u8>,
    /// Clock rate of the negotiated DTMF payload type (8000 or 48000)
    pub dtmf_clock_rate: u32,
    /// True if the remote side offered at least one codec we support
    pub has_supported_codec: bool,
    /// True if `m=audio` uses a secure profile (`RTP/SAVP` or `RTP/SAVPF`)
    pub is_srtp: bool,
    /// Supported SDES-SRTP `a=crypto:` attributes parsed from the remote SDP
    pub crypto_attrs: Vec<SdesCryptoAttribute>,
}

impl SdpSession {
    /// Generates an SDP offer with automatic HD-Voice priority:
    /// `Opus (48 kHz, if libopus available) -> G.722 (16 kHz HD) -> G.711 A-law -> G.711 µ-law`
    /// plus RFC 4733 DTMF telephone-events (supports IPv4 & IPv6).
    pub fn build_offer(local_ip: &str, rtp_port: u16) -> String {
        Self::build_offer_with_direction(local_ip, rtp_port, MediaDirection::SendRecv)
    }

    /// Generates an SDP offer with custom media direction (e.g. sendonly for Hold, sendrecv for Unhold)
    pub fn build_offer_with_direction(local_ip: &str, rtp_port: u16, direction: MediaDirection) -> String {
        Self::build_offer_inner(local_ip, rtp_port, direction, is_opus_available(), None)
    }

    /// Generates an SDP offer with optional SDES-SRTP (`RTP/SAVP` + `a=crypto:` lines).
    pub fn build_offer_with_crypto(
        local_ip: &str,
        rtp_port: u16,
        direction: MediaDirection,
        crypto: Option<&[SdesCryptoAttribute]>,
    ) -> String {
        Self::build_offer_inner(local_ip, rtp_port, direction, is_opus_available(), crypto)
    }

    fn build_offer_inner(
        local_ip: &str,
        rtp_port: u16,
        direction: MediaDirection,
        include_opus: bool,
        crypto: Option<&[SdesCryptoAttribute]>,
    ) -> String {
        let sess_id = rand::random::<u32>() & 0x7fff_ffff;
        let (addr_type, clean_ip) = sdp_addr_type_and_ip(local_ip);
        let (fmts, codec_attrs) = if include_opus {
            (
                format!("{DEFAULT_OPUS_PT} 9 8 0 {DEFAULT_DTMF_PT} {DEFAULT_DTMF_48K_PT}"),
                format!(
                    "a=rtpmap:{DEFAULT_OPUS_PT} opus/48000/2\r\n\
                     a=fmtp:{DEFAULT_OPUS_PT} minptime=10;useinbandfec=1\r\n\
                     a=rtpmap:9 G722/8000\r\n\
                     a=rtpmap:8 PCMA/8000\r\n\
                     a=rtpmap:0 PCMU/8000\r\n\
                     a=rtpmap:{DEFAULT_DTMF_PT} telephone-event/8000\r\n\
                     a=fmtp:{DEFAULT_DTMF_PT} 0-16\r\n\
                     a=rtpmap:{DEFAULT_DTMF_48K_PT} telephone-event/48000\r\n\
                     a=fmtp:{DEFAULT_DTMF_48K_PT} 0-16\r\n"
                ),
            )
        } else {
            (
                format!("9 8 0 {DEFAULT_DTMF_PT}"),
                format!(
                    "a=rtpmap:9 G722/8000\r\n\
                     a=rtpmap:8 PCMA/8000\r\n\
                     a=rtpmap:0 PCMU/8000\r\n\
                     a=rtpmap:{DEFAULT_DTMF_PT} telephone-event/8000\r\n\
                     a=fmtp:{DEFAULT_DTMF_PT} 0-16\r\n"
                ),
            )
        };

        let (proto, crypto_lines) = match crypto {
            Some(list) if !list.is_empty() => {
                let mut lines = String::new();
                for attr in list {
                    lines.push_str(&attr.to_sdp_line());
                    lines.push_str("\r\n");
                }
                ("RTP/SAVP", lines)
            }
            _ => ("RTP/AVP", String::new()),
        };

        format!(
            "v=0\r\n\
            o=- {sess_id} {sess_id} IN {addr_type} {clean_ip}\r\n\
            s=Deskphone\r\n\
            c=IN {addr_type} {clean_ip}\r\n\
            t=0 0\r\n\
            m=audio {rtp_port} {proto} {fmts}\r\n\
            {codec_attrs}\
            {crypto_lines}\
            a=ptime:20\r\n\
            a={}\r\n",
            direction.as_str()
        )
    }

    /// Generates an SDP answer containing exactly the negotiated codec (+ optional DTMF).
    /// Prefer [`SdpSession::build_answer_for_codec`] when an [`AudioCodec`] is already known.
    pub fn build_answer(
        local_ip: &str,
        rtp_port: u16,
        payload_type: u8,
        dtmf_payload_type: Option<u8>,
        direction: MediaDirection,
    ) -> String {
        let codec = AudioCodec::from_static_pt(payload_type)
            .unwrap_or(AudioCodec::Opus { payload_type });
        Self::build_answer_for_codec(
            local_ip,
            rtp_port,
            codec,
            dtmf_payload_type,
            codec.rtp_clock_rate(),
            direction,
        )
    }

    /// Generates an SDP answer containing exactly the negotiated `AudioCodec` (+ optional DTMF).
    pub fn build_answer_for_codec(
        local_ip: &str,
        rtp_port: u16,
        codec: AudioCodec,
        dtmf_payload_type: Option<u8>,
        dtmf_clock_rate: u32,
        direction: MediaDirection,
    ) -> String {
        Self::build_answer_for_codec_with_crypto(
            local_ip,
            rtp_port,
            codec,
            dtmf_payload_type,
            dtmf_clock_rate,
            direction,
            None,
        )
    }

    /// Generates an SDP answer with optional SDES-SRTP (`RTP/SAVP` + chosen `a=crypto:` line).
    pub fn build_answer_for_codec_with_crypto(
        local_ip: &str,
        rtp_port: u16,
        codec: AudioCodec,
        dtmf_payload_type: Option<u8>,
        dtmf_clock_rate: u32,
        direction: MediaDirection,
        crypto: Option<&SdesCryptoAttribute>,
    ) -> String {
        let sess_id = rand::random::<u32>() & 0x7fff_ffff;
        let (addr_type, clean_ip) = sdp_addr_type_and_ip(local_ip);
        let pt = codec.payload_type();
        let mut fmts = pt.to_string();
        let mut attrs = match codec {
            AudioCodec::Opus { payload_type } => format!(
                "a=rtpmap:{payload_type} opus/48000/2\r\n\
                 a=fmtp:{payload_type} minptime=10;useinbandfec=1\r\n"
            ),
            AudioCodec::G722 => "a=rtpmap:9 G722/8000\r\n".to_string(),
            AudioCodec::Pcma => "a=rtpmap:8 PCMA/8000\r\n".to_string(),
            AudioCodec::Pcmu => "a=rtpmap:0 PCMU/8000\r\n".to_string(),
        };
        if let Some(dtmf) = dtmf_payload_type {
            let clk = if dtmf_clock_rate == 48_000 { 48_000 } else { 8_000 };
            fmts.push_str(&format!(" {dtmf}"));
            attrs.push_str(&format!(
                "a=rtpmap:{dtmf} telephone-event/{clk}\r\na=fmtp:{dtmf} 0-16\r\n"
            ));
        }
        let (proto, crypto_line) = match crypto {
            Some(c) => ("RTP/SAVP", format!("{}\r\n", c.to_sdp_line())),
            None => ("RTP/AVP", String::new()),
        };
        format!(
            "v=0\r\n\
            o=- {sess_id} {sess_id} IN {addr_type} {clean_ip}\r\n\
            s=Deskphone\r\n\
            c=IN {addr_type} {clean_ip}\r\n\
            t=0 0\r\n\
            m=audio {rtp_port} {proto} {fmts}\r\n\
            {attrs}\
            {crypto_line}\
            a=ptime:20\r\n\
            a={}\r\n",
            direction.as_str()
        )
    }

    /// Parses an SDP offer or answer to extract remote IP (IPv4 or IPv6), remote audio port,
    /// best mutually supported codec (`Opus > G.722 > G.711`), DTMF payload type, direction,
    /// and SDES-SRTP crypto attributes.
    pub fn parse_answer(sdp_text: &str) -> Result<Self> {
        Self::parse_answer_inner(sdp_text, is_opus_available())
    }

    fn parse_answer_inner(sdp_text: &str, opus_available: bool) -> Result<Self> {
        let mut remote_ip = None;
        let mut remote_port = None;
        let mut offered_pts: Vec<u8> = Vec::new();
        let mut rtpmaps: HashMap<u8, (String, u32)> = HashMap::new();
        let mut direction = MediaDirection::SendRecv;
        let mut dtmf_8k: Option<u8> = None;
        let mut dtmf_48k: Option<u8> = None;
        let mut is_srtp = false;
        let mut crypto_attrs: Vec<SdesCryptoAttribute> = Vec::new();
        let mut in_audio = false;
        let mut seen_audio = false;

        for line in sdp_text.lines() {
            let line = line.trim();
            if line.starts_with("m=") {
                // Nur die erste Audio-Zeile auswerten
                in_audio = line.starts_with("m=audio") && !seen_audio;
                if in_audio {
                    seen_audio = true;
                    // m=audio 10000 RTP/AVP 9 8 0 101   or   m=audio 10000 RTP/SAVP 9 8 0 101
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() >= 2 {
                        if let Ok(port) = parts[1].parse::<u16>() {
                            remote_port = Some(port);
                        }
                    }
                    if parts.len() >= 3 {
                        let proto = parts[2].to_ascii_uppercase();
                        is_srtp = proto.contains("SAVP");
                    }
                    offered_pts = parts
                        .iter()
                        .skip(3)
                        .filter_map(|p| p.parse::<u8>().ok())
                        .collect();
                }
            } else if line.starts_with("c=") {
                // c=IN IP4 192.168.1.1 or c=IN IP6 2001:db8::1 (media-level overrides session-level)
                if !seen_audio || in_audio {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() >= 3 {
                        // Strip optional TTL/address-count suffix (`224.2.1.1/127`)
                        let addr_raw = strip_ipv6_brackets(parts[2].split('/').next().unwrap_or(parts[2]));
                        if let Ok(ip) = addr_raw.parse::<IpAddr>() {
                            if ip.is_unspecified() {
                                // c=IN IP4 0.0.0.0 or c=IN IP6 :: indicates hold in RFC 2543
                                direction = MediaDirection::SendOnly;
                            }
                            remote_ip = Some(ip);
                        }
                    }
                }
            } else if let Some(attr) = line.strip_prefix("a=") {
                if !seen_audio || in_audio {
                    if attr == "sendonly" || attr == "recvonly" || attr == "inactive" || attr == "sendrecv" {
                        direction = MediaDirection::parse(attr);
                    } else if let Some(crypto_val) = attr.strip_prefix("crypto:") {
                        if let Some(parsed) = SdesCryptoAttribute::parse_value(crypto_val) {
                            crypto_attrs.push(parsed);
                        }
                    } else if let Some(map) = attr.strip_prefix("rtpmap:") {
                        // a=rtpmap:111 opus/48000/2  or  a=rtpmap:101 telephone-event/8000
                        let mut it = map.split_whitespace();
                        if let (Some(pt_s), Some(enc)) = (it.next(), it.next()) {
                            if let Ok(pt) = pt_s.parse::<u8>() {
                                let mut enc_parts = enc.split('/');
                                let name = enc_parts.next().unwrap_or("").to_ascii_lowercase();
                                let clock = enc_parts
                                    .next()
                                    .and_then(|c| c.parse::<u32>().ok())
                                    .unwrap_or(8_000);
                                if name == "telephone-event" {
                                    if clock == 48_000 {
                                        dtmf_48k = Some(pt);
                                    } else if clock == 8_000 {
                                        dtmf_8k = Some(pt);
                                    }
                                } else {
                                    rtpmaps.insert(pt, (name, clock));
                                }
                            }
                        }
                    }
                }
            }
        }

        // Select the highest-quality mutually supported codec (`Opus > G.722 > G.711`),
        // preserving remote preference order within equal quality tiers (e.g. PCMU vs PCMA).
        let mut best_codec: Option<AudioCodec> = None;
        for &pt in &offered_pts {
            let candidate = if let Some((name, clock)) = rtpmaps.get(&pt) {
                match (name.as_str(), *clock) {
                    ("opus", 48_000) if opus_available => Some(AudioCodec::Opus { payload_type: pt }),
                    ("g722", _) => Some(AudioCodec::G722),
                    ("pcma", 8_000) => Some(AudioCodec::Pcma),
                    ("pcmu", 8_000) => Some(AudioCodec::Pcmu),
                    _ => None,
                }
            } else {
                AudioCodec::from_static_pt(pt)
            };

            if let Some(c) = candidate {
                if best_codec.map_or(true, |cur| c.quality_tier() > cur.quality_tier()) {
                    best_codec = Some(c);
                }
            }
        }

        let selected_codec = best_codec.unwrap_or(AudioCodec::Pcma);
        let filter_dtmf = |opt: Option<u8>| -> Option<u8> {
            opt.filter(|pt| offered_pts.is_empty() || offered_pts.contains(pt))
        };
        let dtmf_8k = filter_dtmf(dtmf_8k);
        let dtmf_48k = filter_dtmf(dtmf_48k);
        let (dtmf_payload_type, dtmf_clock_rate) = if selected_codec.rtp_clock_rate() == 48_000 {
            if let Some(pt) = dtmf_48k {
                (Some(pt), 48_000)
            } else if let Some(pt) = dtmf_8k {
                (Some(pt), 8_000)
            } else {
                (None, 48_000)
            }
        } else {
            (dtmf_8k, 8_000)
        };

        let ip = remote_ip.ok_or_else(|| anyhow!("Could not extract remote IP from SDP"))?;
        let port = remote_port.ok_or_else(|| anyhow!("Could not extract remote audio port from SDP"))?;

        Ok(Self {
            remote_ip: Some(ip),
            remote_port: Some(port),
            selected_codec,
            selected_payload_type: selected_codec.payload_type(),
            direction,
            dtmf_payload_type,
            dtmf_clock_rate,
            has_supported_codec: best_codec.is_some() || offered_pts.is_empty(),
            is_srtp,
            crypto_attrs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtp::srtp::SrtpSuite;

    #[test]
    fn offer_contains_hd_codecs_and_g711_fallback() {
        let offer_with_opus =
            SdpSession::build_offer_inner("10.0.0.5", 10002, MediaDirection::SendRecv, true, None);
        assert!(offer_with_opus.contains("m=audio 10002 RTP/AVP 111 9 8 0 101 102"));
        assert!(offer_with_opus.contains("a=rtpmap:111 opus/48000/2"));
        assert!(offer_with_opus.contains("a=rtpmap:9 G722/8000"));
        assert!(offer_with_opus.contains("a=rtpmap:8 PCMA/8000"));
        assert!(offer_with_opus.contains("a=rtpmap:0 PCMU/8000"));

        let offer_no_opus =
            SdpSession::build_offer_inner("10.0.0.5", 10002, MediaDirection::SendRecv, false, None);
        assert!(offer_no_opus.contains("m=audio 10002 RTP/AVP 9 8 0 101"));
        assert!(!offer_no_opus.contains("opus"));
        assert!(offer_no_opus.contains("a=rtpmap:9 G722/8000"));
    }

    #[test]
    fn ipv6_and_sdes_srtp_offer_and_parse_roundtrip() {
        let offers = SdesCryptoAttribute::generate_default_offers();
        let sdp = SdpSession::build_offer_inner(
            "2001:db8::42",
            12000,
            MediaDirection::SendRecv,
            false,
            Some(&offers),
        );
        assert!(sdp.contains("IN IP6 2001:db8::42"));
        assert!(sdp.contains("m=audio 12000 RTP/SAVP 9 8 0 101"));
        assert!(sdp.contains("a=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:"));
        assert!(sdp.contains("a=crypto:2 AES_CM_128_HMAC_SHA1_32 inline:"));

        let parsed = SdpSession::parse_answer_inner(&sdp, false).unwrap();
        assert_eq!(parsed.remote_ip, Some("2001:db8::42".parse().unwrap()));
        assert_eq!(parsed.remote_port, Some(12000));
        assert!(parsed.is_srtp);
        assert_eq!(parsed.crypto_attrs.len(), 2);
        assert_eq!(parsed.crypto_attrs[0].suite, SrtpSuite::AesCm128HmacSha1_80);
        assert_eq!(parsed.crypto_attrs[1].suite, SrtpSuite::AesCm128HmacSha1_32);
    }

    #[test]
    fn prefers_opus_when_available_and_falls_back_cleanly_without_libopus() {
        let sdp = "v=0\r\no=- 1 1 IN IP4 10.0.0.10\r\ns=-\r\nc=IN IP4 10.0.0.10\r\nt=0 0\r\n\
                   m=audio 40000 RTP/AVP 106 0 8 96\r\na=rtpmap:106 opus/48000/2\r\n\
                   a=rtpmap:96 telephone-event/8000\r\na=sendrecv\r\n";

        let with_opus = SdpSession::parse_answer_inner(sdp, true).unwrap();
        assert_eq!(with_opus.selected_codec, AudioCodec::Opus { payload_type: 106 });
        assert_eq!(with_opus.selected_payload_type, 106);
        assert_eq!(with_opus.dtmf_payload_type, Some(96));
        assert!(with_opus.has_supported_codec);

        let without_opus = SdpSession::parse_answer_inner(sdp, false).unwrap();
        assert_eq!(without_opus.selected_codec, AudioCodec::Pcmu);
        assert_eq!(without_opus.selected_payload_type, 0);
        assert_eq!(without_opus.dtmf_payload_type, Some(96));
        assert!(without_opus.has_supported_codec);
    }

    #[test]
    fn negotiates_g722_hd_on_swyx_offer_even_after_g711() {
        // Real SwyxWare SDP offers: `9 8 0 18` or `8 0 9 18`
        let sdp = "v=0\r\no=- 1 1 IN IP4 10.0.0.27\r\ns=-\r\nc=IN IP4 10.0.0.27\r\nt=0 0\r\n\
                   m=audio 55846 RTP/AVP 8 0 9 18 101\r\n\
                   a=rtpmap:8 PCMA/8000\r\na=rtpmap:0 PCMU/8000\r\na=rtpmap:9 G722/8000\r\n\
                   a=rtpmap:18 G729/8000\r\na=rtpmap:101 telephone-event/8000\r\na=sendrecv\r\n";
        let s = SdpSession::parse_answer_inner(sdp, true).unwrap();
        assert_eq!(s.selected_codec, AudioCodec::G722);
        assert_eq!(s.selected_payload_type, 9);
        assert_eq!(s.dtmf_payload_type, Some(101));
        assert!(s.has_supported_codec);
    }

    #[test]
    fn detects_unsupported_codecs() {
        let sdp = "v=0\r\nc=IN IP4 1.2.3.4\r\nm=audio 4000 RTP/AVP 18 4\r\n";
        let s = SdpSession::parse_answer(sdp).unwrap();
        assert!(!s.has_supported_codec);
    }

    #[test]
    fn answer_contains_single_negotiated_codec() {
        let ans_pcmu = SdpSession::build_answer("10.0.0.5", 10004, 0, Some(96), MediaDirection::SendRecv);
        assert!(ans_pcmu.contains("m=audio 10004 RTP/AVP 0 96"));
        assert!(ans_pcmu.contains("a=rtpmap:0 PCMU/8000"));
        assert!(ans_pcmu.contains("a=rtpmap:96 telephone-event/8000"));

        let ans_g722 = SdpSession::build_answer_for_codec(
            "10.0.0.5",
            10006,
            AudioCodec::G722,
            Some(101),
            8_000,
            MediaDirection::SendRecv,
        );
        assert!(ans_g722.contains("m=audio 10006 RTP/AVP 9 101"));
        assert!(ans_g722.contains("a=rtpmap:9 G722/8000"));

        let ans_opus = SdpSession::build_answer_for_codec(
            "10.0.0.5",
            10008,
            AudioCodec::Opus { payload_type: 111 },
            Some(102),
            48_000,
            MediaDirection::SendRecv,
        );
        assert!(ans_opus.contains("m=audio 10008 RTP/AVP 111 102"));
        assert!(ans_opus.contains("a=rtpmap:111 opus/48000/2"));
        assert!(ans_opus.contains("a=rtpmap:102 telephone-event/48000"));
    }
}
