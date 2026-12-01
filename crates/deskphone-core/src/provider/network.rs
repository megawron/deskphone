use std::net::{SocketAddr, ToSocketAddrs};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::net::UdpSocket;
use tokio::time::timeout;

/// Resolves a hostname or IP + port asynchronously, preferring an IPv4 address
/// to match Deskphone's IPv4 SIP/RTP sockets.
pub async fn resolve_socket_addr_v4(host: &str, port: u16) -> anyhow::Result<SocketAddr> {
    let trimmed = host.trim();
    if let Ok(addr) = format!("{}:{}", trimmed, port).parse::<SocketAddr>() {
        return Ok(addr);
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((trimmed, port))
        .await
        .map_err(|e| anyhow::anyhow!("Could not resolve {}:{} ({})", trimmed, port, e))?
        .collect();
    addrs
        .iter()
        .copied()
        .find(|a| a.is_ipv4())
        .or_else(|| addrs.into_iter().next())
        .ok_or_else(|| anyhow::anyhow!("No IP address found for {}:{}", trimmed, port))
}

/// Automatically detects the local IPv4 address used to reach the target server (IP or hostname)
pub fn get_local_ip_for(target_host: &str, target_port: u16) -> String {
    let target = (target_host.trim(), target_port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut it| {
            let all: Vec<SocketAddr> = it.by_ref().collect();
            all.iter()
                .copied()
                .find(|a| a.is_ipv4())
                .or_else(|| all.into_iter().next())
        });
    if let Ok(socket) = std::net::UdpSocket::bind("0.0.0.0:0") {
        let connected = match target {
            Some(addr) => socket.connect(addr).is_ok(),
            None => socket.connect((target_host.trim(), target_port)).is_ok(),
        };
        if connected {
            if let Ok(addr) = socket.local_addr() {
                return addr.ip().to_string();
            }
        }
    }
    "127.0.0.1".to_string()
}

/// Checks if a TCP port is open and accepting connections
pub async fn check_tcp_port(server: &str, port: u16, timeout_ms: u64) -> bool {
    let addr = format!("{}:{}", server.trim(), port);
    match timeout(Duration::from_millis(timeout_ms), TcpStream::connect(&addr)).await {
        Ok(Ok(_)) => true,
        _ => false,
    }
}

/// Sends a lightweight SIP OPTIONS probe packet to test UDP SIP responsiveness (supports IP or hostname)
pub async fn check_udp_sip(server: &str, port: u16, timeout_ms: u64) -> bool {
    let target = match timeout(
        Duration::from_millis(timeout_ms),
        resolve_socket_addr_v4(server, port),
    )
    .await
    {
        Ok(Ok(addr)) => addr,
        _ => return false,
    };
    if let Ok(socket) = UdpSocket::bind("0.0.0.0:0").await {
        let ping = format!(
            "OPTIONS sip:{} SIP/2.0\r\n\
            Via: SIP/2.0/UDP 127.0.0.1:50600;branch=z9hG4bKprobe\r\n\
            Max-Forwards: 70\r\n\
            To: <sip:{}>\r\n\
            From: <sip:probe@127.0.0.1>;tag=probe1\r\n\
            Call-ID: probe-{}@127.0.0.1\r\n\
            CSeq: 1 OPTIONS\r\n\
            Content-Length: 0\r\n\r\n",
            server, server, uuid::Uuid::new_v4()
        );
        let _ = socket.send_to(ping.as_bytes(), target).await;

        let mut buf = [0u8; 1024];
        match timeout(Duration::from_millis(timeout_ms), socket.recv_from(&mut buf)).await {
            Ok(Ok((len, _))) => len > 0,
            _ => false,
        }
    } else {
        false
    }
}
