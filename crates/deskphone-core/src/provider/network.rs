use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::time::Duration;
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::timeout;

/// Removes optional RFC 3986 brackets around an IPv6 literal (`"[::1]"` -> `"::1"`).
pub fn strip_ipv6_brackets(host: &str) -> &str {
    let trimmed = host.trim();
    if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() >= 2 {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

/// Formats a hostname or IP address for use inside a SIP URI or Via/Contact header,
/// bracketing bare IPv6 addresses (`"2001:db8::1"` -> `"[2001:db8::1]"`).
pub fn format_sip_host(host: &str) -> String {
    let bare = strip_ipv6_brackets(host);
    if bare.parse::<std::net::Ipv6Addr>().is_ok() || bare.contains(':') {
        format!("[{}]", bare)
    } else {
        bare.to_string()
    }
}

/// Formats `host:port` safely for both IPv4/hostnames and IPv6 literals (`[::1]:5060`).
pub fn format_host_port(host: &str, port: u16) -> String {
    format!("{}:{}", format_sip_host(host), port)
}

/// Returns `true` if `host` is an IPv4 or IPv6 literal (with or without IPv6 brackets).
pub fn is_ip_literal(host: &str) -> bool {
    strip_ipv6_brackets(host).parse::<IpAddr>().is_ok()
}

/// Resolves a hostname or IP + port asynchronously, returning all candidate socket addresses
/// (both IPv4 and IPv6).
pub async fn resolve_socket_addrs(host: &str, port: u16) -> anyhow::Result<Vec<SocketAddr>> {
    let bare = strip_ipv6_brackets(host);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((bare, port))
        .await
        .map_err(|e| anyhow::anyhow!("Could not resolve {}:{} ({})", bare, port, e))?
        .collect();
    if addrs.is_empty() {
        return Err(anyhow::anyhow!("No IP address found for {}:{}", bare, port));
    }
    Ok(addrs)
}

/// Resolves a hostname or IP + port asynchronously, preferring an address whose family
/// matches `prefer_ipv6` (falling back to the other family automatically for IPv6-only /
/// DS-Lite or IPv4-only networks).
pub async fn resolve_socket_addr_for_family(
    host: &str,
    port: u16,
    prefer_ipv6: bool,
) -> anyhow::Result<SocketAddr> {
    let addrs = resolve_socket_addrs(host, port).await?;
    addrs
        .iter()
        .copied()
        .find(|a| a.is_ipv6() == prefer_ipv6)
        .or_else(|| addrs.into_iter().next())
        .ok_or_else(|| anyhow::anyhow!("No IP address found for {}:{}", host, port))
}

/// Resolves a hostname or IP + port asynchronously, supporting both IPv4 and IPv6.
/// When a host has both A and AAAA records, prefers an address family that actually has
/// local routing available (preferring IPv4 on dual-stack hosts for broad PBX compatibility,
/// and seamlessly using IPv6 on DS-Lite / IPv6-only connections).
pub async fn resolve_socket_addr(host: &str, port: u16) -> anyhow::Result<SocketAddr> {
    let addrs = resolve_socket_addrs(host, port).await?;
    // Prefer an address whose family can actually bind & route locally
    for want_v6 in [false, true] {
        if let Some(candidate) = addrs.iter().copied().find(|a| a.is_ipv6() == want_v6) {
            let bind_any = if want_v6 { "[::]:0" } else { "0.0.0.0:0" };
            if let Ok(sock) = std::net::UdpSocket::bind(bind_any) {
                if sock.connect(candidate).is_ok() {
                    return Ok(candidate);
                }
            }
        }
    }
    addrs
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("No IP address found for {}:{}", host, port))
}

/// Backwards-compatible alias that prefers IPv4 when available and falls back to IPv6.
pub async fn resolve_socket_addr_v4(host: &str, port: u16) -> anyhow::Result<SocketAddr> {
    resolve_socket_addr(host, port).await
}

/// Automatically detects the local IPv4 or IPv6 address used to reach `target_host:target_port`.
pub fn get_local_ip_for(target_host: &str, target_port: u16) -> String {
    let bare = strip_ipv6_brackets(target_host);
    let candidates: Vec<SocketAddr> = if let Ok(ip) = bare.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, target_port)]
    } else {
        (bare, target_port)
            .to_socket_addrs()
            .map(|it| it.collect())
            .unwrap_or_default()
    };

    // Try IPv4 first on dual-stack, then IPv6 (e.g. DS-Lite / IPv6-only servers)
    for want_v6 in [false, true] {
        if let Some(target) = candidates.iter().copied().find(|a| a.is_ipv6() == want_v6) {
            let bind_any = if want_v6 { "[::]:0" } else { "0.0.0.0:0" };
            if let Ok(socket) = std::net::UdpSocket::bind(bind_any) {
                if socket.connect(target).is_ok() {
                    if let Ok(local) = socket.local_addr() {
                        return local.ip().to_string();
                    }
                }
            }
        }
    }
    if bare.parse::<std::net::Ipv6Addr>().is_ok() {
        "::1".to_string()
    } else {
        "127.0.0.1".to_string()
    }
}

/// Checks if a TCP port is open and accepting connections (IPv4 and IPv6).
pub async fn check_tcp_port(server: &str, port: u16, timeout_ms: u64) -> bool {
    let addr = format_host_port(server, port);
    matches!(
        timeout(Duration::from_millis(timeout_ms), TcpStream::connect(&addr)).await,
        Ok(Ok(_))
    )
}

/// Sends a lightweight SIP OPTIONS probe packet to test UDP SIP responsiveness (IPv4 and IPv6).
pub async fn check_udp_sip(server: &str, port: u16, timeout_ms: u64) -> bool {
    let target = match timeout(
        Duration::from_millis(timeout_ms),
        resolve_socket_addr(server, port),
    )
    .await
    {
        Ok(Ok(addr)) => addr,
        _ => return false,
    };
    let (bind_addr, local_host) = if target.is_ipv6() {
        ("[::]:0", "[::1]")
    } else {
        ("0.0.0.0:0", "127.0.0.1")
    };
    let target_host = format_sip_host(server);
    if let Ok(socket) = UdpSocket::bind(bind_addr).await {
        let ping = format!(
            "OPTIONS sip:{target_host} SIP/2.0\r\n\
            Via: SIP/2.0/UDP {local_host}:50600;branch=z9hG4bKprobe;rport\r\n\
            Max-Forwards: 70\r\n\
            To: <sip:{target_host}>\r\n\
            From: <sip:probe@{local_host}>;tag=probe1\r\n\
            Call-ID: probe-{}@{local_host}\r\n\
            CSeq: 1 OPTIONS\r\n\
            Content-Length: 0\r\n\r\n",
            uuid::Uuid::new_v4()
        );
        let _ = socket.send_to(ping.as_bytes(), target).await;

        let mut buf = [0u8; 1024];
        matches!(
            timeout(Duration::from_millis(timeout_ms), socket.recv_from(&mut buf)).await,
            Ok(Ok((len, _))) if len > 0
        )
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_ipv4_ipv6_and_hostnames_correctly() {
        assert_eq!(format_sip_host("192.168.1.1"), "192.168.1.1");
        assert_eq!(format_sip_host("sip.example.org"), "sip.example.org");
        assert_eq!(format_sip_host("::1"), "[::1]");
        assert_eq!(format_sip_host("[::1]"), "[::1]");
        assert_eq!(format_sip_host("2001:db8::42"), "[2001:db8::42]");

        assert_eq!(format_host_port("127.0.0.1", 5060), "127.0.0.1:5060");
        assert_eq!(format_host_port("::1", 5061), "[::1]:5061");
        assert_eq!(format_host_port("[2001:db8::1]", 5061), "[2001:db8::1]:5061");
        assert_eq!(format_host_port("tel.t-online.de", 5060), "tel.t-online.de:5060");

        assert!(is_ip_literal("127.0.0.1"));
        assert!(is_ip_literal("::1"));
        assert!(is_ip_literal("[2001:db8::1]"));
        assert!(!is_ip_literal("sipgate.de"));
    }

    #[tokio::test]
    async fn resolves_ipv4_and_ipv6_literals() {
        let v4 = resolve_socket_addr("127.0.0.1", 5060).await.unwrap();
        assert_eq!(v4, "127.0.0.1:5060".parse().unwrap());

        let v6 = resolve_socket_addr("::1", 5061).await.unwrap();
        assert_eq!(v6, "[::1]:5061".parse().unwrap());

        let v6_bracketed = resolve_socket_addr("[::1]", 5061).await.unwrap();
        assert_eq!(v6_bracketed, "[::1]:5061".parse().unwrap());
    }
}
