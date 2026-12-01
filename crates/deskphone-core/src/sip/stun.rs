//! Pure-Rust RFC 5389 STUN Binding client and RFC 3581 `Via` NAT parameter helpers.
//!
//! Running STUN directly on the bound SIP or RTP `UdpSocket` discovers the exact
//! public NAT mapping (`XOR-MAPPED-ADDRESS`) for that socket — supporting both
//! IPv4 and IPv6 without external dependencies.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;
use anyhow::{anyhow, Result};
use tokio::net::UdpSocket;
use tokio::time::{timeout, Instant};

use crate::provider::network::{resolve_socket_addr_for_family, strip_ipv6_brackets};

const STUN_BINDING_REQUEST: u16 = 0x0001;
const STUN_BINDING_RESPONSE: u16 = 0x0101;
const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

/// Parses a STUN server specification such as `"stun.sipgate.net"`,
/// `"stun:stun.l.google.com:19302"`, or `"[::1]:3478"` into `(host, port)`.
pub fn parse_stun_server(spec: &str) -> Option<(String, u16)> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let no_scheme = trimmed
        .strip_prefix("stun:")
        .or_else(|| trimmed.strip_prefix("stuns:"))
        .unwrap_or(trimmed)
        .trim();
    if no_scheme.is_empty() {
        return None;
    }

    // Bracketed IPv6: `[::1]:3478` or `[::1]`
    if let Some(rest) = no_scheme.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        let after = &rest[end + 1..];
        let port = if let Some(p_str) = after.strip_prefix(':') {
            p_str.parse::<u16>().ok().filter(|&p| p > 0)?
        } else {
            3478
        };
        return Some((host.to_string(), port));
    }

    if let Some((h, p_str)) = no_scheme.rsplit_once(':') {
        if !h.contains(':') {
            if let Ok(port) = p_str.parse::<u16>() {
                if port > 0 && !h.is_empty() {
                    return Some((h.to_string(), port));
                }
            }
        }
    }

    Some((strip_ipv6_brackets(no_scheme).to_string(), 3478))
}

/// Builds a 20-byte RFC 5389 STUN Binding Request with the given 96-bit transaction ID.
pub fn build_binding_request(tx_id: [u8; 12]) -> [u8; 20] {
    let mut pkt = [0u8; 20];
    pkt[0..2].copy_from_slice(&STUN_BINDING_REQUEST.to_be_bytes());
    pkt[2..4].copy_from_slice(&0u16.to_be_bytes()); // Message Length = 0
    pkt[4..8].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
    pkt[8..20].copy_from_slice(&tx_id);
    pkt
}

/// Parses a STUN Binding Response, verifying the magic cookie and transaction ID,
/// and extracts `XOR-MAPPED-ADDRESS` (preferred) or `MAPPED-ADDRESS`.
pub fn parse_binding_response(pkt: &[u8], expected_tx_id: [u8; 12]) -> Result<SocketAddr> {
    if pkt.len() < 20 {
        return Err(anyhow!("STUN packet too short ({} bytes)", pkt.len()));
    }
    let msg_type = u16::from_be_bytes([pkt[0], pkt[1]]);
    if msg_type != STUN_BINDING_RESPONSE {
        return Err(anyhow!("Not a STUN Binding Response (0x{:04x})", msg_type));
    }
    let msg_len = u16::from_be_bytes([pkt[2], pkt[3]]) as usize;
    let cookie = u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]);
    if cookie != STUN_MAGIC_COOKIE {
        return Err(anyhow!("Invalid STUN magic cookie"));
    }
    if pkt[8..20] != expected_tx_id {
        return Err(anyhow!("STUN transaction ID mismatch"));
    }

    let end = (20 + msg_len).min(pkt.len());
    let mut pos = 20;
    let mut fallback_mapped: Option<SocketAddr> = None;

    while pos + 4 <= end {
        let attr_type = u16::from_be_bytes([pkt[pos], pkt[pos + 1]]);
        let attr_len = u16::from_be_bytes([pkt[pos + 2], pkt[pos + 3]]) as usize;
        let val_start = pos + 4;
        let val_end = val_start + attr_len;
        if val_end > end {
            break;
        }
        let val = &pkt[val_start..val_end];

        match attr_type {
            ATTR_XOR_MAPPED_ADDRESS => {
                if let Some(addr) = decode_xor_mapped_address(val, expected_tx_id) {
                    return Ok(addr);
                }
            }
            ATTR_MAPPED_ADDRESS => {
                if fallback_mapped.is_none() {
                    fallback_mapped = decode_mapped_address(val);
                }
            }
            _ => {}
        }

        // RFC 5389 §15: Attributes are padded to 4-byte boundaries
        let padded = (attr_len + 3) & !3;
        pos = val_start + padded;
    }

    fallback_mapped.ok_or_else(|| anyhow!("STUN response contained no mapped address"))
}

fn decode_xor_mapped_address(val: &[u8], tx_id: [u8; 12]) -> Option<SocketAddr> {
    if val.len() < 4 {
        return None;
    }
    let family = val[1];
    let xport = u16::from_be_bytes([val[2], val[3]]) ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
    match family {
        0x01 if val.len() >= 8 => {
            let cookie_bytes = STUN_MAGIC_COOKIE.to_be_bytes();
            let ip = Ipv4Addr::new(
                val[4] ^ cookie_bytes[0],
                val[5] ^ cookie_bytes[1],
                val[6] ^ cookie_bytes[2],
                val[7] ^ cookie_bytes[3],
            );
            Some(SocketAddr::new(IpAddr::V4(ip), xport))
        }
        0x02 if val.len() >= 20 => {
            let mut mask = [0u8; 16];
            mask[0..4].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
            mask[4..16].copy_from_slice(&tx_id);
            let mut octets = [0u8; 16];
            for i in 0..16 {
                octets[i] = val[4 + i] ^ mask[i];
            }
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), xport))
        }
        _ => None,
    }
}

fn decode_mapped_address(val: &[u8]) -> Option<SocketAddr> {
    if val.len() < 4 {
        return None;
    }
    let family = val[1];
    let port = u16::from_be_bytes([val[2], val[3]]);
    match family {
        0x01 if val.len() >= 8 => {
            let ip = Ipv4Addr::new(val[4], val[5], val[6], val[7]);
            Some(SocketAddr::new(IpAddr::V4(ip), port))
        }
        0x02 if val.len() >= 20 => {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&val[4..20]);
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        _ => None,
    }
}

/// Discovers the external/reflexive NAT socket address for an already-bound `UdpSocket`
/// by querying `stun_server` (e.g. `"stun.sipgate.net:3478"`).
///
/// Must be called on the socket before its main receiver loop starts (e.g. right after
/// binding an RTP or SIP UDP socket).
pub async fn stun_discover_on_socket(
    socket: &UdpSocket,
    stun_server: &str,
    total_timeout: Duration,
) -> Result<SocketAddr> {
    let (host, port) = parse_stun_server(stun_server)
        .ok_or_else(|| anyhow!("Invalid STUN server '{}'", stun_server))?;
    let socket_is_v6 = socket.local_addr().map(|a| a.is_ipv6()).unwrap_or(false);
    let server_addr = timeout(
        total_timeout,
        resolve_socket_addr_for_family(&host, port, socket_is_v6),
    )
    .await
    .map_err(|_| anyhow!("STUN DNS resolution timed out for {}", stun_server))??;

    if server_addr.is_ipv6() != socket_is_v6 {
        return Err(anyhow!(
            "STUN server {} address family does not match bound UDP socket",
            stun_server
        ));
    }

    let tx_id: [u8; 12] = rand::random();
    let req = build_binding_request(tx_id);
    socket.send_to(&req, server_addr).await?;

    let deadline = Instant::now() + total_timeout;
    let mut retx_sent = false;
    let mut buf = [0u8; 1024];

    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(anyhow!("STUN discovery timed out for {}", stun_server));
        }
        let step_deadline = if !retx_sent {
            (now + Duration::from_millis(400)).min(deadline)
        } else {
            deadline
        };
        match timeout(step_deadline.saturating_duration_since(now), socket.recv_from(&mut buf)).await {
            Ok(Ok((len, _))) => {
                if let Ok(mapped) = parse_binding_response(&buf[..len], tx_id) {
                    return Ok(mapped);
                }
            }
            Ok(Err(e)) => return Err(anyhow!("STUN socket recv error: {}", e)),
            Err(_) => {
                if !retx_sent && Instant::now() < deadline {
                    retx_sent = true;
                    let _ = socket.send_to(&req, server_addr).await;
                }
            }
        }
    }
}

/// Extracts RFC 3581 `received=<ip>` and `rport=<port>` NAT parameters from the topmost `Via` header
/// of a SIP response.
pub fn parse_via_nat_address(via_header: &str) -> (Option<IpAddr>, Option<u16>) {
    // Only inspect the topmost Via header (before any comma-separated subsequent Via entries)
    let top = via_header.split(',').next().unwrap_or(via_header);
    let mut received: Option<IpAddr> = None;
    let mut rport: Option<u16> = None;

    for param in top.split(';').skip(1) {
        let trimmed = param.trim();
        let lower = trimmed.to_ascii_lowercase();
        if let Some(val) = lower.strip_prefix("received=") {
            let raw = strip_ipv6_brackets(&trimmed[trimmed.len() - val.len()..]);
            if let Ok(ip) = raw.parse::<IpAddr>() {
                if !ip.is_unspecified() {
                    received = Some(ip);
                }
            }
        } else if let Some(val) = lower.strip_prefix("rport=") {
            if let Ok(port) = val.trim().parse::<u16>() {
                if port > 0 {
                    rport = Some(port);
                }
            }
        }
    }

    (received, rport)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stun_server_variants() {
        assert_eq!(parse_stun_server("stun.sipgate.net"), Some(("stun.sipgate.net".into(), 3478)));
        assert_eq!(parse_stun_server("stun:stun.l.google.com:19302"), Some(("stun.l.google.com".into(), 19302)));
        assert_eq!(parse_stun_server("[::1]:3478"), Some(("::1".into(), 3478)));
        assert_eq!(parse_stun_server(""), None);
    }

    #[test]
    fn decodes_xor_mapped_address_ipv4_and_ipv6() {
        let tx_id = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c];

        // IPv4: 198.51.100.42:54321
        let mut resp4 = Vec::new();
        resp4.extend_from_slice(&STUN_BINDING_RESPONSE.to_be_bytes());
        resp4.extend_from_slice(&12u16.to_be_bytes());
        resp4.extend_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
        resp4.extend_from_slice(&tx_id);
        resp4.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
        resp4.extend_from_slice(&8u16.to_be_bytes());
        resp4.push(0x00);
        resp4.push(0x01); // IPv4
        let xport = 54321u16 ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
        resp4.extend_from_slice(&xport.to_be_bytes());
        let cb = STUN_MAGIC_COOKIE.to_be_bytes();
        resp4.extend_from_slice(&[198 ^ cb[0], 51 ^ cb[1], 100 ^ cb[2], 42 ^ cb[3]]);

        let parsed4 = parse_binding_response(&resp4, tx_id).unwrap();
        assert_eq!(parsed4, "198.51.100.42:54321".parse().unwrap());

        // Mismatched tx_id must fail
        let mut wrong_tx = tx_id;
        wrong_tx[0] ^= 0xFF;
        assert!(parse_binding_response(&resp4, wrong_tx).is_err());

        // IPv6: [2001:db8::99]:41234
        let v6: Ipv6Addr = "2001:db8::99".parse().unwrap();
        let mut mask = [0u8; 16];
        mask[0..4].copy_from_slice(&cb);
        mask[4..16].copy_from_slice(&tx_id);
        let mut xip6 = [0u8; 16];
        for i in 0..16 {
            xip6[i] = v6.octets()[i] ^ mask[i];
        }
        let mut resp6 = Vec::new();
        resp6.extend_from_slice(&STUN_BINDING_RESPONSE.to_be_bytes());
        resp6.extend_from_slice(&24u16.to_be_bytes());
        resp6.extend_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
        resp6.extend_from_slice(&tx_id);
        resp6.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
        resp6.extend_from_slice(&20u16.to_be_bytes());
        resp6.push(0x00);
        resp6.push(0x02); // IPv6
        let xport6 = 41234u16 ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
        resp6.extend_from_slice(&xport6.to_be_bytes());
        resp6.extend_from_slice(&xip6);

        let parsed6 = parse_binding_response(&resp6, tx_id).unwrap();
        assert_eq!(parsed6, "[2001:db8::99]:41234".parse().unwrap());
    }

    #[tokio::test]
    async fn loopback_stun_discovery_on_bound_socket() {
        let mock_stun = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let stun_addr = mock_stun.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let mut buf = [0u8; 512];
            let (len, src) = mock_stun.recv_from(&mut buf).await.unwrap();
            assert_eq!(len, 20);
            let mut tx = [0u8; 12];
            tx.copy_from_slice(&buf[8..20]);

            // Reply with XOR-MAPPED-ADDRESS = 203.0.113.7:src.port()
            let mut resp = Vec::new();
            resp.extend_from_slice(&STUN_BINDING_RESPONSE.to_be_bytes());
            resp.extend_from_slice(&12u16.to_be_bytes());
            resp.extend_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
            resp.extend_from_slice(&tx);
            resp.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
            resp.extend_from_slice(&8u16.to_be_bytes());
            resp.push(0x00);
            resp.push(0x01);
            let xport = src.port() ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
            resp.extend_from_slice(&xport.to_be_bytes());
            let cb = STUN_MAGIC_COOKIE.to_be_bytes();
            resp.extend_from_slice(&[203 ^ cb[0], 0 ^ cb[1], 113 ^ cb[2], 7 ^ cb[3]]);
            mock_stun.send_to(&resp, src).await.unwrap();
        });

        let client_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let local_port = client_sock.local_addr().unwrap().port();
        let mapped = stun_discover_on_socket(
            &client_sock,
            &format!("127.0.0.1:{}", stun_addr.port()),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        server.await.unwrap();

        assert_eq!(mapped.ip(), IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)));
        assert_eq!(mapped.port(), local_port);
    }

    #[test]
    fn parses_via_received_and_rport() {
        let (ip, port) = parse_via_nat_address(
            "SIP/2.0/UDP 192.168.1.50:50600;branch=z9hG4bKabc;received=203.0.113.9;rport=61422, SIP/2.0/UDP 10.0.0.1:5060;rport=9999",
        );
        assert_eq!(ip, Some("203.0.113.9".parse().unwrap()));
        assert_eq!(port, Some(61422));

        // Bare rport without value must yield None
        let (ip2, port2) = parse_via_nat_address("SIP/2.0/UDP 10.0.0.5:50600;branch=z9hG4bK1;rport");
        assert_eq!(ip2, None);
        assert_eq!(port2, None);

        // IPv6 received parameter
        let (ip6, port6) = parse_via_nat_address(
            "SIP/2.0/UDP [fd00::1]:50600;branch=z9hG4bK1;received=2001:db8::5;rport=51234",
        );
        assert_eq!(ip6, Some("2001:db8::5".parse().unwrap()));
        assert_eq!(port6, Some(51234));
    }
}
