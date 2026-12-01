//! Pure-Rust RFC 1035 / RFC 3263 DNS SRV lookup for universal SIP server discovery
//! (`_sips._tcp.<domain>`, `_sip._tcp.<domain>`, `_sip._udp.<domain>`).
//!
//! Many public VoIP providers (such as Deutsche Telekom `tel.t-online.de`, Sipgate,
//! Easybell, NFON, Placetel, and hosted 3CX/Kamailio clusters) publish SIP targets via
//! DNS SRV records rather than a single A/AAAA record on port 5060.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use anyhow::{anyhow, Result};
use tokio::net::UdpSocket;
use tokio::time::timeout;
use tracing::debug;

const DNS_TYPE_SRV: u16 = 33;
const DNS_CLASS_IN: u16 = 1;
const MAX_COMPRESSION_JUMPS: usize = 32;

/// A single DNS SRV target record (RFC 2782).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrvRecord {
    pub priority: u16,
    pub weight: u16,
    pub port: u16,
    pub target: String,
}

/// Parses system DNS resolvers from `/etc/resolv.conf` (supports IPv4 and IPv6 nameservers).
pub fn system_nameservers() -> Vec<SocketAddr> {
    let Ok(content) = std::fs::read_to_string("/etc/resolv.conf") else {
        return Vec::new();
    };
    parse_resolv_conf(&content)
}

pub(crate) fn parse_resolv_conf(content: &str) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    for line in content.lines() {
        let stripped = line.split('#').next().unwrap_or("").split(';').next().unwrap_or("").trim();
        let mut parts = stripped.split_whitespace();
        if parts.next() == Some("nameserver") {
            if let Some(ip_raw) = parts.next() {
                // Strip optional IPv6 scope ID (`fe80::1%eth0`)
                let ip_clean = ip_raw.split('%').next().unwrap_or(ip_raw);
                if let Ok(ip) = ip_clean.parse::<IpAddr>() {
                    let addr = SocketAddr::new(ip, 53);
                    if !out.contains(&addr) {
                        out.push(addr);
                    }
                }
            }
        }
    }
    out
}

/// Looks up DNS SRV records for `service_name` (e.g. `"_sips._tcp.example.org"`)
/// using the system's configured nameservers. Returns records sorted per RFC 2782
/// (`priority ASC`, `weight DESC`).
pub async fn lookup_srv(service_name: &str, per_server_timeout: Duration) -> Vec<SrvRecord> {
    let servers = system_nameservers();
    if servers.is_empty() {
        return Vec::new();
    }
    for ns in servers.into_iter().take(3) {
        match lookup_srv_from(service_name, ns, per_server_timeout).await {
            Ok(records) if !records.is_empty() => return records,
            Ok(_) => {
                // Authoritative empty/NXDOMAIN answer from a working resolver — no need to hammer backups
                return Vec::new();
            }
            Err(e) => {
                debug!("DNS SRV query {} against {} failed: {}", service_name, ns, e);
            }
        }
    }
    Vec::new()
}

/// Queries a specific DNS resolver (`nameserver`) over UDP for SRV records of `service_name`.
pub async fn lookup_srv_from(
    service_name: &str,
    nameserver: SocketAddr,
    query_timeout: Duration,
) -> Result<Vec<SrvRecord>> {
    let tx_id: u16 = rand::random();
    let query = build_srv_query(service_name, tx_id)?;

    let bind_addr = if nameserver.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let socket = UdpSocket::bind(bind_addr).await?;
    socket.send_to(&query, nameserver).await?;

    let mut buf = [0u8; 2048];
    let (len, _) = timeout(query_timeout, socket.recv_from(&mut buf))
        .await
        .map_err(|_| anyhow!("DNS SRV timeout for {}", service_name))??;

    parse_srv_response(&buf[..len], tx_id)
}

/// Builds a standard RFC 1035 DNS query packet for `QTYPE=SRV`, `QCLASS=IN`.
pub(crate) fn build_srv_query(domain: &str, tx_id: u16) -> Result<Vec<u8>> {
    let domain = domain.trim().trim_end_matches('.');
    if domain.is_empty() || domain.len() > 253 {
        return Err(anyhow!("Invalid DNS domain name: '{}'", domain));
    }

    let mut pkt = Vec::with_capacity(64);
    pkt.extend_from_slice(&tx_id.to_be_bytes());
    pkt.extend_from_slice(&0x0100u16.to_be_bytes()); // Standard query, RD=1
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT = 1
    pkt.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT = 0
    pkt.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT = 0
    pkt.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT = 0

    for label in domain.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(anyhow!("Invalid DNS label '{}' in '{}'", label, domain));
        }
        pkt.push(label.len() as u8);
        pkt.extend_from_slice(label.as_bytes());
    }
    pkt.push(0); // Root terminator
    pkt.extend_from_slice(&DNS_TYPE_SRV.to_be_bytes());
    pkt.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
    Ok(pkt)
}

/// Parses an RFC 1035 DNS response packet and returns sorted SRV records.
pub(crate) fn parse_srv_response(pkt: &[u8], expected_tx_id: u16) -> Result<Vec<SrvRecord>> {
    if pkt.len() < 12 {
        return Err(anyhow!("DNS response too short ({} bytes)", pkt.len()));
    }
    let tx_id = u16::from_be_bytes([pkt[0], pkt[1]]);
    if tx_id != expected_tx_id {
        return Err(anyhow!("DNS response transaction ID mismatch"));
    }
    let flags = u16::from_be_bytes([pkt[2], pkt[3]]);
    let is_response = (flags & 0x8000) != 0;
    if !is_response {
        return Err(anyhow!("DNS packet is not a response"));
    }
    let rcode = flags & 0x000F;
    if rcode == 3 {
        // NXDOMAIN -> no SRV records
        return Ok(Vec::new());
    }
    if rcode != 0 {
        return Err(anyhow!("DNS server returned error RCODE {}", rcode));
    }

    let qdcount = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
    let ancount = u16::from_be_bytes([pkt[6], pkt[7]]) as usize;

    let mut offset = 12;
    for _ in 0..qdcount {
        let (_, next) = decode_dns_name(pkt, offset)?;
        offset = next + 4; // QTYPE (2) + QCLASS (2)
        if offset > pkt.len() {
            return Err(anyhow!("Truncated DNS question section"));
        }
    }

    let mut records = Vec::new();
    for _ in 0..ancount {
        let (_, next) = decode_dns_name(pkt, offset)?;
        if next + 10 > pkt.len() {
            return Err(anyhow!("Truncated DNS answer header"));
        }
        let rtype = u16::from_be_bytes([pkt[next], pkt[next + 1]]);
        let rclass = u16::from_be_bytes([pkt[next + 2], pkt[next + 3]]);
        let rdlength = u16::from_be_bytes([pkt[next + 8], pkt[next + 9]]) as usize;
        let rdata_start = next + 10;
        let rdata_end = rdata_start + rdlength;
        if rdata_end > pkt.len() {
            return Err(anyhow!("Truncated DNS answer RDATA"));
        }

        if rtype == DNS_TYPE_SRV && rclass == DNS_CLASS_IN && rdlength >= 7 {
            let priority = u16::from_be_bytes([pkt[rdata_start], pkt[rdata_start + 1]]);
            let weight = u16::from_be_bytes([pkt[rdata_start + 2], pkt[rdata_start + 3]]);
            let port = u16::from_be_bytes([pkt[rdata_start + 4], pkt[rdata_start + 5]]);
            let (target, _) = decode_dns_name(pkt, rdata_start + 6)?;
            // RFC 2782: Target "." (empty after trimming) means "service decidedly not available"
            if !target.is_empty() && port > 0 {
                records.push(SrvRecord {
                    priority,
                    weight,
                    port,
                    target,
                });
            }
        }
        offset = rdata_end;
    }

    records.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| b.weight.cmp(&a.weight)));
    Ok(records)
}

/// Decodes a DNS domain name starting at `offset`, safely following RFC 1035 compression pointers.
fn decode_dns_name(pkt: &[u8], start: usize) -> Result<(String, usize)> {
    let mut labels = Vec::new();
    let mut pos = start;
    let mut jumped = false;
    let mut end_offset = start;
    let mut jumps = 0;

    loop {
        if pos >= pkt.len() {
            return Err(anyhow!("DNS name exceeds packet length"));
        }
        let len = pkt[pos];
        if len == 0 {
            if !jumped {
                end_offset = pos + 1;
            }
            break;
        }
        if (len & 0xC0) == 0xC0 {
            if pos + 1 >= pkt.len() {
                return Err(anyhow!("Truncated DNS compression pointer"));
            }
            if !jumped {
                end_offset = pos + 2;
                jumped = true;
            }
            let ptr = (((len & 0x3F) as usize) << 8) | (pkt[pos + 1] as usize);
            if ptr >= pkt.len() {
                return Err(anyhow!("DNS compression pointer out of bounds"));
            }
            jumps += 1;
            if jumps > MAX_COMPRESSION_JUMPS {
                return Err(anyhow!("DNS compression pointer loop detected"));
            }
            pos = ptr;
        } else if (len & 0xC0) == 0 {
            let label_len = len as usize;
            let label_start = pos + 1;
            let label_end = label_start + label_len;
            if label_end > pkt.len() {
                return Err(anyhow!("Truncated DNS label"));
            }
            let label = std::str::from_utf8(&pkt[label_start..label_end])
                .map_err(|_| anyhow!("Non-UTF8 DNS label"))?;
            labels.push(label.to_string());
            pos = label_end;
        } else {
            return Err(anyhow!("Unsupported DNS label prefix 0x{:02x}", len));
        }
    }

    Ok((labels.join("."), end_offset))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_resolv_conf_ipv4_and_ipv6() {
        let sample = "\
# Generated by systemd-resolved
nameserver 127.0.0.53
nameserver 2001:4860:4860::8888 # Google DNS
nameserver fe80::1%eth0
search local.lan
";
        let ns = parse_resolv_conf(sample);
        assert_eq!(
            ns,
            vec![
                "127.0.0.53:53".parse().unwrap(),
                "[2001:4860:4860::8888]:53".parse().unwrap(),
                "[fe80::1]:53".parse().unwrap(),
            ]
        );
    }

    #[tokio::test]
    async fn loopback_mock_dns_srv_lookup_sorts_by_priority_and_weight() {
        let mock_dns = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let ns_addr = mock_dns.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            let mut buf = [0u8; 512];
            let (len, src) = mock_dns.recv_from(&mut buf).await.unwrap();
            assert!(len >= 12);

            // Echo transaction ID, set QR=1, RD=1, RA=1, QDCOUNT=1, ANCOUNT=2
            let mut resp = Vec::new();
            resp.extend_from_slice(&buf[0..2]); // TX ID
            resp.extend_from_slice(&0x8180u16.to_be_bytes());
            resp.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
            resp.extend_from_slice(&2u16.to_be_bytes()); // ANCOUNT
            resp.extend_from_slice(&0u16.to_be_bytes());
            resp.extend_from_slice(&0u16.to_be_bytes());
            // Copy original question verbatim
            resp.extend_from_slice(&buf[12..len]);

            let push_srv = |out: &mut Vec<u8>, prio: u16, weight: u16, port: u16, host: &str| {
                // Compression pointer back to QNAME at offset 12 (0xC00C)
                out.extend_from_slice(&[0xC0, 0x0C]);
                out.extend_from_slice(&DNS_TYPE_SRV.to_be_bytes());
                out.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
                out.extend_from_slice(&300u32.to_be_bytes()); // TTL
                let mut rdata = Vec::new();
                rdata.extend_from_slice(&prio.to_be_bytes());
                rdata.extend_from_slice(&weight.to_be_bytes());
                rdata.extend_from_slice(&port.to_be_bytes());
                for label in host.split('.') {
                    rdata.push(label.len() as u8);
                    rdata.extend_from_slice(label.as_bytes());
                }
                rdata.push(0);
                out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
                out.extend_from_slice(&rdata);
            };

            // Lower priority (20) first, higher priority (10) second -> parser must sort!
            push_srv(&mut resp, 20, 5, 5061, "backup.sip.example.org");
            push_srv(&mut resp, 10, 50, 5061, "primary.sip.example.org");

            mock_dns.send_to(&resp, src).await.unwrap();
        });

        let records = lookup_srv_from(
            "_sips._tcp.example.org",
            ns_addr,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        server_task.await.unwrap();

        assert_eq!(records.len(), 2);
        assert_eq!(records[0].target, "primary.sip.example.org");
        assert_eq!(records[0].port, 5061);
        assert_eq!(records[0].priority, 10);
        assert_eq!(records[1].target, "backup.sip.example.org");
        assert_eq!(records[1].priority, 20);
    }

    #[test]
    fn rejects_compression_pointer_loop() {
        let mut pkt = vec![0u8; 16];
        pkt[0..2].copy_from_slice(&0x1234u16.to_be_bytes());
        pkt[2..4].copy_from_slice(&0x8180u16.to_be_bytes());
        pkt[4..6].copy_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
        pkt[12] = 0xC0;
        pkt[13] = 0x0C; // points to itself!
        assert!(parse_srv_response(&pkt, 0x1234).is_err());
    }
}
