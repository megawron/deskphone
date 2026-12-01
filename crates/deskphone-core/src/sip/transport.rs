//! Unified SIP transport layer supporting UDP, TCP, and TLS (`SIPS`, RFC 3261 / RFC 5626).
//!
//! - **UDP:** Datagrams with optional pre-loop RFC 5389 STUN discovery directly on the bound socket.
//! - **TCP / TLS:** Byte-stream connections with incremental RFC 3261 §18.3 `Content-Length`
//!   framing (`SipStreamFramer`), RFC 5626 CRLF keepalives, WebPKI + Linux system CA validation,
//!   and automatic background reconnection.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use anyhow::{anyhow, Result};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tracing::{debug, info, warn};

use crate::provider::network::strip_ipv6_brackets;

const MAX_SIP_HEADER_BYTES: usize = 64 * 1024;
const MAX_SIP_BODY_BYTES: usize = 1024 * 1024;

/// Transport protocol used for SIP signaling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SipTransportKind {
    #[default]
    Udp,
    Tcp,
    Tls,
}

impl SipTransportKind {
    /// Transport token for SIP `Via` headers (`UDP`, `TCP`, `TLS`).
    pub fn via_proto(&self) -> &'static str {
        match self {
            SipTransportKind::Udp => "UDP",
            SipTransportKind::Tcp => "TCP",
            SipTransportKind::Tls => "TLS",
        }
    }

    /// Optional `;transport=...` URI parameter for `Contact` / `Request-URI`.
    pub fn uri_param(&self) -> Option<&'static str> {
        match self {
            SipTransportKind::Udp => None,
            SipTransportKind::Tcp => Some("tcp"),
            SipTransportKind::Tls => Some("tls"),
        }
    }

    /// Returns `true` for reliable byte-stream transports (TCP, TLS) where RFC 3261
    /// client/server transaction timers MUST NOT retransmit requests or 2xx responses.
    pub fn is_reliable(&self) -> bool {
        !matches!(self, SipTransportKind::Udp)
    }

    /// Returns `true` for TLS-encrypted SIP signaling.
    pub fn is_encrypted(&self) -> bool {
        matches!(self, SipTransportKind::Tls)
    }

    /// Standard RFC 3261 SIP port for this transport (`5061` for TLS, `5060` for UDP/TCP).
    pub fn default_port(&self) -> u16 {
        match self {
            SipTransportKind::Tls => 5061,
            SipTransportKind::Udp | SipTransportKind::Tcp => 5060,
        }
    }
}

/// Events emitted by [`SipTransport`] to the SIP dispatcher loop.
pub enum TransportEvent {
    /// A complete raw SIP message received from `src`.
    Message { raw: Vec<u8>, src: SocketAddr },
    /// A TCP or TLS stream dropped and successfully reconnected (triggers immediate re-REGISTER).
    Reconnected { local_addr: SocketAddr },
}

/// Incremental RFC 3261 §18.3 SIP message framer for TCP and TLS byte streams.
#[derive(Debug, Default)]
pub struct SipStreamFramer {
    buf: Vec<u8>,
}

impl SipStreamFramer {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn push(&mut self, chunk: &[u8]) {
        self.buf.extend_from_slice(chunk);
    }

    /// Extracts the next complete SIP message from the buffer, if available.
    /// Automatically strips RFC 5626 CRLF keepalive bytes between messages.
    pub fn next_message(&mut self) -> Result<Option<Vec<u8>>> {
        // Strip leading CRLF keepalives
        let leading_crlf = self
            .buf
            .iter()
            .take_while(|&&b| b == b'\r' || b == b'\n')
            .count();
        if leading_crlf > 0 {
            self.buf.drain(..leading_crlf);
        }
        if self.buf.is_empty() {
            return Ok(None);
        }

        let Some(header_end) = find_subsequence(&self.buf, b"\r\n\r\n") else {
            if self.buf.len() > MAX_SIP_HEADER_BYTES {
                self.buf.clear();
                return Err(anyhow!("SIP stream header exceeded {} bytes", MAX_SIP_HEADER_BYTES));
            }
            return Ok(None);
        };

        let header_bytes = &self.buf[..header_end];
        let header_text = std::str::from_utf8(header_bytes)
            .map_err(|_| anyhow!("Invalid UTF-8 in SIP stream headers"))?;

        let mut content_len: usize = 0;
        for line in header_text.split("\r\n").skip(1) {
            if let Some((name, val)) = line.split_once(':') {
                let n = name.trim();
                if n.eq_ignore_ascii_case("content-length") || n.eq_ignore_ascii_case("l") {
                    content_len = val
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| anyhow!("Invalid Content-Length header '{}'", val.trim()))?;
                    break;
                }
            }
        }

        if content_len > MAX_SIP_BODY_BYTES {
            self.buf.clear();
            return Err(anyhow!("SIP stream body exceeded {} bytes", MAX_SIP_BODY_BYTES));
        }

        let total_len = header_end + 4 + content_len;
        if self.buf.len() < total_len {
            return Ok(None);
        }

        let msg: Vec<u8> = self.buf.drain(..total_len).collect();
        Ok(Some(msg))
    }
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Active SIP signaling transport handle (cheaply cloneable).
#[derive(Clone)]
pub struct SipTransport {
    kind: SipTransportKind,
    local_addr: Arc<RwLock<SocketAddr>>,
    backend: TransportBackend,
    shutdown: Arc<watch::Sender<bool>>,
}

#[derive(Clone)]
enum TransportBackend {
    Udp(Arc<UdpSocket>),
    Stream(mpsc::Sender<Vec<u8>>),
}

impl SipTransport {
    /// Connects/binds the requested SIP transport and returns `(transport, inbound_rx, stun_addr)`.
    pub async fn connect(
        kind: SipTransportKind,
        bind_addr: SocketAddr,
        server_addr: SocketAddr,
        tls_server_name: &str,
        tls_allow_invalid_certs: bool,
        stun_server: Option<&str>,
    ) -> Result<(Self, mpsc::Receiver<TransportEvent>, Option<SocketAddr>)> {
        let (event_tx, event_rx) = mpsc::channel(128);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let shutdown = Arc::new(shutdown_tx);

        match kind {
            SipTransportKind::Udp => {
                let socket = UdpSocket::bind(bind_addr).await?;
                let actual_local = socket.local_addr()?;
                info!("SIP UDP socket bound to {}", actual_local);

                // Optional STUN discovery right on the SIP socket BEFORE starting the recv loop
                let stun_mapped = if let Some(stun) = stun_server.map(str::trim).filter(|s| !s.is_empty()) {
                    match super::stun::stun_discover_on_socket(&socket, stun, Duration::from_secs(2)).await {
                        Ok(mapped) => {
                            info!("STUN discovered SIP public address {} (local {})", mapped, actual_local);
                            Some(mapped)
                        }
                        Err(e) => {
                            debug!("STUN SIP discovery failed for {}: {}", stun, e);
                            None
                        }
                    }
                } else {
                    None
                };

                let socket = Arc::new(socket);
                let rx_sock = socket.clone();
                let mut rx_stop = shutdown_rx;
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65535];
                    loop {
                        tokio::select! {
                            _ = rx_stop.changed() => break,
                            res = rx_sock.recv_from(&mut buf) => {
                                match res {
                                    Ok((len, src)) => {
                                        // Ignore pure CRLF keepalive pings
                                        if buf[..len].iter().all(|b| *b == b'\r' || *b == b'\n') {
                                            continue;
                                        }
                                        if event_tx
                                            .send(TransportEvent::Message {
                                                raw: buf[..len].to_vec(),
                                                src,
                                            })
                                            .await
                                            .is_err()
                                        {
                                            break;
                                        }
                                    }
                                    Err(e) => {
                                        // e.g. ICMP port unreachable — keep dispatcher alive
                                        debug!("SIP UDP recv error: {}", e);
                                        tokio::time::sleep(Duration::from_millis(20)).await;
                                    }
                                }
                            }
                        }
                    }
                });

                let transport = Self {
                    kind,
                    local_addr: Arc::new(RwLock::new(actual_local)),
                    backend: TransportBackend::Udp(socket),
                    shutdown,
                };
                Ok((transport, event_rx, stun_mapped))
            }

            SipTransportKind::Tcp => {
                let initial_stream = connect_tcp_stream(server_addr).await?;
                let actual_local = initial_stream.local_addr()?;
                info!("SIP TCP connected to {} (local {})", server_addr, actual_local);

                let local_addr_arc = Arc::new(RwLock::new(actual_local));
                let (write_tx, mut write_rx) = mpsc::channel::<Vec<u8>>(128);
                let local_for_task = local_addr_arc.clone();
                let mut stop_rx = shutdown_rx;

                tokio::spawn(async move {
                    let mut current = Some(initial_stream);
                    let mut backoff = Duration::from_secs(1);

                    loop {
                        let stream = match current.take() {
                            Some(s) => s,
                            None => {
                                tokio::select! {
                                    _ = stop_rx.changed() => break,
                                    _ = tokio::time::sleep(backoff) => {}
                                }
                                match connect_tcp_stream(server_addr).await {
                                    Ok(s) => {
                                        backoff = Duration::from_secs(1);
                                        if let Ok(la) = s.local_addr() {
                                            if let Ok(mut g) = local_for_task.write() {
                                                *g = la;
                                            }
                                            info!("SIP TCP reconnected to {} (local {})", server_addr, la);
                                            let _ = event_tx.send(TransportEvent::Reconnected { local_addr: la }).await;
                                        }
                                        s
                                    }
                                    Err(e) => {
                                        warn!("SIP TCP reconnect to {} failed: {}", server_addr, e);
                                        backoff = (backoff * 2).min(Duration::from_secs(15));
                                        continue;
                                    }
                                }
                            }
                        };

                        let (reader, writer) = stream.into_split();
                        let should_stop = run_stream_io(
                            reader,
                            writer,
                            server_addr,
                            &mut write_rx,
                            &event_tx,
                            &mut stop_rx,
                        )
                        .await;
                        if should_stop {
                            break;
                        }
                        warn!("SIP TCP connection to {} closed; scheduling reconnect", server_addr);
                    }
                });

                let transport = Self {
                    kind,
                    local_addr: local_addr_arc,
                    backend: TransportBackend::Stream(write_tx),
                    shutdown,
                };
                Ok((transport, event_rx, None))
            }

            SipTransportKind::Tls => {
                let tls_connector = build_tls_connector(tls_allow_invalid_certs)?;
                let server_name_owned = tls_server_name.to_string();
                let initial_stream =
                    connect_tls_stream(server_addr, &server_name_owned, &tls_connector).await?;
                let actual_local = initial_stream.get_ref().0.local_addr()?;
                info!(
                    "SIP TLS (SIPS) connected to {} (SNI '{}', local {})",
                    server_addr, server_name_owned, actual_local
                );

                let local_addr_arc = Arc::new(RwLock::new(actual_local));
                let (write_tx, mut write_rx) = mpsc::channel::<Vec<u8>>(128);
                let local_for_task = local_addr_arc.clone();
                let mut stop_rx = shutdown_rx;

                tokio::spawn(async move {
                    let mut current = Some(initial_stream);
                    let mut backoff = Duration::from_secs(1);

                    loop {
                        let stream = match current.take() {
                            Some(s) => s,
                            None => {
                                tokio::select! {
                                    _ = stop_rx.changed() => break,
                                    _ = tokio::time::sleep(backoff) => {}
                                }
                                match connect_tls_stream(server_addr, &server_name_owned, &tls_connector).await {
                                    Ok(s) => {
                                        backoff = Duration::from_secs(1);
                                        if let Ok(la) = s.get_ref().0.local_addr() {
                                            if let Ok(mut g) = local_for_task.write() {
                                                *g = la;
                                            }
                                            info!("SIP TLS reconnected to {} (local {})", server_addr, la);
                                            let _ = event_tx.send(TransportEvent::Reconnected { local_addr: la }).await;
                                        }
                                        s
                                    }
                                    Err(e) => {
                                        warn!("SIP TLS reconnect to {} failed: {}", server_addr, e);
                                        backoff = (backoff * 2).min(Duration::from_secs(15));
                                        continue;
                                    }
                                }
                            }
                        };

                        let (reader, writer) = tokio::io::split(stream);
                        let should_stop = run_stream_io(
                            reader,
                            writer,
                            server_addr,
                            &mut write_rx,
                            &event_tx,
                            &mut stop_rx,
                        )
                        .await;
                        if should_stop {
                            break;
                        }
                        warn!("SIP TLS connection to {} closed; scheduling reconnect", server_addr);
                    }
                });

                let transport = Self {
                    kind,
                    local_addr: local_addr_arc,
                    backend: TransportBackend::Stream(write_tx),
                    shutdown,
                };
                Ok((transport, event_rx, None))
            }
        }
    }

    pub fn kind(&self) -> SipTransportKind {
        self.kind
    }

    pub fn is_reliable(&self) -> bool {
        self.kind.is_reliable()
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
            .read()
            .map(|g| *g)
            .unwrap_or_else(|_| "0.0.0.0:5060".parse().unwrap())
    }

    /// Sends raw SIP bytes over UDP (to `dest`) or over the connected TCP/TLS stream.
    pub async fn send_to(&self, data: &[u8], dest: SocketAddr) -> Result<()> {
        match &self.backend {
            TransportBackend::Udp(sock) => {
                sock.send_to(data, dest).await?;
                Ok(())
            }
            TransportBackend::Stream(tx) => {
                tx.send(data.to_vec())
                    .await
                    .map_err(|_| anyhow!("SIP {:?} transport stream closed", self.kind))?;
                Ok(())
            }
        }
    }

    /// Sends a lightweight RFC 5626 double-CRLF keepalive ping (`\r\n\r\n`).
    pub async fn send_keepalive_crlf(&self, dest: SocketAddr) -> Result<()> {
        self.send_to(b"\r\n\r\n", dest).await
    }

    /// Signals background reader/reconnect tasks to terminate cleanly.
    pub fn shutdown(&self) {
        let _ = self.shutdown.send(true);
    }
}

async fn connect_tcp_stream(server_addr: SocketAddr) -> Result<TcpStream> {
    let stream = timeout(Duration::from_secs(8), TcpStream::connect(server_addr))
        .await
        .map_err(|_| anyhow!("TCP connection to {} timed out", server_addr))??;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

async fn connect_tls_stream(
    server_addr: SocketAddr,
    tls_server_name: &str,
    connector: &TlsConnector,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>> {
    let tcp = connect_tcp_stream(server_addr).await?;
    let sni = parse_server_name(tls_server_name, server_addr)?;
    let tls = timeout(Duration::from_secs(10), connector.connect(sni, tcp))
        .await
        .map_err(|_| anyhow!("TLS handshake with {} timed out", server_addr))?
        .map_err(|e| anyhow!("TLS handshake with {} failed: {}", tls_server_name, e))?;
    Ok(tls)
}

fn parse_server_name(host: &str, fallback_addr: SocketAddr) -> Result<ServerName<'static>> {
    let bare = strip_ipv6_brackets(host);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(ServerName::IpAddress(ip.into()));
    }
    if !bare.is_empty() {
        if let Ok(dns) = ServerName::try_from(bare.to_string()) {
            return Ok(dns);
        }
    }
    Ok(ServerName::IpAddress(fallback_addr.ip().into()))
}

/// Runs bidirectional stream I/O until the connection drops (returns `false`) or shutdown/channel close (returns `true`).
async fn run_stream_io<R, W>(
    mut reader: R,
    mut writer: W,
    server_addr: SocketAddr,
    write_rx: &mut mpsc::Receiver<Vec<u8>>,
    event_tx: &mpsc::Sender<TransportEvent>,
    stop_rx: &mut watch::Receiver<bool>,
) -> bool
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut framer = SipStreamFramer::new();
    let mut read_buf = vec![0u8; 8192];

    loop {
        tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    let _ = writer.shutdown().await;
                    return true;
                }
            }
            out = write_rx.recv() => {
                match out {
                    Some(bytes) => {
                        if let Err(e) = writer.write_all(&bytes).await {
                            debug!("SIP stream write error: {}", e);
                            return false;
                        }
                        if let Err(e) = writer.flush().await {
                            debug!("SIP stream flush error: {}", e);
                            return false;
                        }
                    }
                    None => {
                        let _ = writer.shutdown().await;
                        return true;
                    }
                }
            }
            read_res = reader.read(&mut read_buf) => {
                match read_res {
                    Ok(0) => {
                        debug!("SIP stream EOF from {}", server_addr);
                        return false;
                    }
                    Ok(n) => {
                        framer.push(&read_buf[..n]);
                        loop {
                            match framer.next_message() {
                                Ok(Some(msg)) => {
                                    if event_tx
                                        .send(TransportEvent::Message {
                                            raw: msg,
                                            src: server_addr,
                                        })
                                        .await
                                        .is_err()
                                    {
                                        return true;
                                    }
                                }
                                Ok(None) => break,
                                Err(e) => {
                                    warn!("SIP stream framing error from {}: {}", server_addr, e);
                                    return false;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        debug!("SIP stream read error from {}: {}", server_addr, e);
                        return false;
                    }
                }
            }
        }
    }
}

/// Builds a `TlsConnector` backed by `ring`, Mozilla WebPKI root CAs, and system Linux CA bundles.
pub fn build_tls_connector(allow_invalid_certs: bool) -> Result<TlsConnector> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| anyhow!("Failed to initialize TLS protocol versions: {}", e))?;

    let config = if allow_invalid_certs {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnyCertVerifier))
            .with_no_client_auth()
    } else {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        load_system_ca_bundles(&mut roots);
        builder.with_root_certificates(roots).with_no_client_auth()
    };

    Ok(TlsConnector::from(Arc::new(config)))
}

/// Loads additional trusted root certificates from standard Linux CA bundle locations
/// so enterprise / self-hosted PBXs signed by an internal corporate CA work seamlessly.
fn load_system_ca_bundles(roots: &mut RootCertStore) {
    const PATHS: [&str; 4] = [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem",
        "/etc/ssl/cert.pem",
    ];
    for path in PATHS {
        let Ok(content) = std::fs::read_to_string(path) else {
            continue;
        };
        let mut added = 0usize;
        for der in extract_pem_certs(&content) {
            if roots.add(der).is_ok() {
                added += 1;
            }
        }
        if added > 0 {
            debug!("Loaded {} system CA certificates from {}", added, path);
            break;
        }
    }
}

fn extract_pem_certs(pem: &str) -> Vec<CertificateDer<'static>> {
    let mut certs = Vec::new();
    let mut in_cert = false;
    let mut b64 = String::new();

    for line in pem.lines() {
        let trimmed = line.trim();
        if trimmed == "-----BEGIN CERTIFICATE-----" {
            in_cert = true;
            b64.clear();
        } else if trimmed == "-----END CERTIFICATE-----" {
            if in_cert {
                if let Ok(der) = BASE64.decode(&b64) {
                    certs.push(CertificateDer::from(der));
                }
            }
            in_cert = false;
            b64.clear();
        } else if in_cert {
            b64.push_str(trimmed);
        }
    }
    certs
}

/// Opt-in verifier used ONLY when `tls_allow_invalid_certs` is explicitly enabled
/// (e.g. local self-signed PBX certificates or loopback integration tests).
#[derive(Debug)]
struct AcceptAnyCertVerifier;

impl ServerCertVerifier for AcceptAnyCertVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framer_handles_fragmented_coalesced_and_keepalive_messages() {
        let msg1 = b"SIP/2.0 200 OK\r\nVia: SIP/2.0/TCP 127.0.0.1:5060\r\nContent-Length: 5\r\n\r\nhello";
        let msg2 = b"OPTIONS sip:100@example.org SIP/2.0\r\nl: 0\r\n\r\n";

        let mut framer = SipStreamFramer::new();
        // Leading keepalives + partial first message
        framer.push(b"\r\n\r\n");
        framer.push(&msg1[..20]);
        assert!(framer.next_message().unwrap().is_none());

        // Remainder of msg1 + keepalive + msg2 all in one TCP segment
        let mut combined = Vec::new();
        combined.extend_from_slice(&msg1[20..]);
        combined.extend_from_slice(b"\r\n\r\n");
        combined.extend_from_slice(msg2);
        framer.push(&combined);

        assert_eq!(framer.next_message().unwrap().unwrap(), msg1);
        assert_eq!(framer.next_message().unwrap().unwrap(), msg2);
        assert!(framer.next_message().unwrap().is_none());
    }

    #[test]
    fn framer_handles_byte_by_byte_trickle() {
        let msg = b"BYE sip:100@pbx SIP/2.0\r\nCall-ID: xyz\r\nContent-Length: 3\r\n\r\nabc";
        let mut framer = SipStreamFramer::new();
        let mut out = None;
        for &b in msg {
            framer.push(&[b]);
            if let Some(m) = framer.next_message().unwrap() {
                out = Some(m);
            }
        }
        assert_eq!(out.unwrap(), msg);
    }

    #[test]
    fn builds_strict_tls_connector_with_roots() {
        let conn = build_tls_connector(false);
        assert!(conn.is_ok());
    }
}
