//! Loopback call-flow tests against a minimal PBX mock (behaves like SwyxServer:
//! `100 Trying` before anything else, REGISTER/INVITE without digest challenge).
//! These tests never touch a real network or PBX.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::net::UdpSocket;

use super::client::{SipClient, SipConfig, SipEvent};
use super::message::SipMessage;
use crate::rtp::RtpPacket;

const TO: Duration = Duration::from_secs(3);

fn config(server_port: u16, local_port: u16) -> SipConfig {
    SipConfig {
        server_ip: "127.0.0.1".into(),
        server_port,
        username: "{11111111-2222-4333-8444-555555555555}".into(),
        password: "psk-secret".into(),
        realm: "127.0.0.1".into(),
        local_ip: "127.0.0.1".into(),
        local_port,
        swyx_compat: true,
        ..Default::default()
    }
}

fn free_udp_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT_PORT: AtomicU16 = AtomicU16::new(41200);
    loop {
        let candidate = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
        if std::net::UdpSocket::bind(("127.0.0.1", candidate)).is_ok() {
            return candidate;
        }
    }
}

async fn recv_msg(sock: &UdpSocket) -> (SipMessage, std::net::SocketAddr) {
    let mut buf = vec![0u8; 65535];
    let (len, src) = tokio::time::timeout(TO, sock.recv_from(&mut buf))
        .await
        .expect("timeout waiting for SIP message")
        .unwrap();
    (SipMessage::parse(&buf[..len]).unwrap(), src)
}

/// Receives the next request with the given method (skips e.g. INVITE retransmissions)
async fn recv_request(sock: &UdpSocket, method: &str) -> (SipMessage, std::net::SocketAddr) {
    loop {
        let (m, src) = recv_msg(sock).await;
        if m.method() == Some(method) {
            return (m, src);
        }
    }
}

fn reply(req: &SipMessage, code: u16, reason: &str, to_tag: Option<&str>) -> SipMessage {
    let mut r = SipMessage::new_response(code, reason);
    for h in ["Via", "From", "Call-ID", "CSeq"] {
        if let Some(v) = req.get_header(h) {
            r.set_header(h, v);
        }
    }
    let to = req.get_header("To").unwrap_or("").to_string();
    match to_tag {
        Some(t) if !to.contains("tag=") => r.set_header("To", &format!("{};tag={}", to, t)),
        _ => r.set_header("To", &to),
    }
    r
}

fn offered_port(sdp: &[u8]) -> u16 {
    let s = String::from_utf8_lossy(sdp);
    let line = s.lines().find(|l| l.starts_with("m=audio")).expect("no m=audio");
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

fn pbx_sdp(rtp_port: u16) -> Vec<u8> {
    format!(
        "v=0\r\no=SwyxServer 1 1 IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\n\
         m=audio {rtp_port} RTP/AVP 8 101\r\na=rtpmap:8 PCMA/8000\r\na=rtpmap:101 telephone-event/8000\r\na=sendrecv\r\n"
    )
    .into_bytes()
}

#[tokio::test]
async fn outbound_call_with_100_trying_and_no_challenge() {
    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = pbx.local_addr().unwrap().port();
    let pbx_rtp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_rtp_port = pbx_rtp.local_addr().unwrap().port();

    let (client, mut events) = SipClient::new(config(pbx_port, free_udp_port())).await.unwrap();
    let client = Arc::new(client);

    let dial_client = client.clone();
    let dial = tokio::spawn(async move { dial_client.dial_with_call_id("cid-out-1", "102").await });

    // INVITE
    let (inv, src) = recv_request(&pbx, "INVITE").await;
    assert!(super::client::ALLOW_METHODS.contains("INVITE"));
    let SipMessage { ref msg_type, .. } = inv;
    if let super::message::SipMessageType::Request { uri, .. } = msg_type {
        assert_eq!(uri, "sip:102@127.0.0.1");
    }
    let from = inv.get_header("From").unwrap();
    assert!(from.contains("%7b11111111"), "From must use the registered (encoded) binding: {from}");
    assert!(!from.contains('{'));
    assert_eq!(inv.get_header("Call-ID"), Some("cid-out-1"));
    let offer_sdp = String::from_utf8_lossy(&inv.body);
    assert!(offer_sdp.contains("a=rtpmap:9 G722/8000"), "{offer_sdp}");
    assert!(offer_sdp.contains("a=rtpmap:8 PCMA/8000"), "{offer_sdp}");
    let sdp_port = offered_port(&inv.body);
    let (inv_cseq, _) = inv.cseq().unwrap();

    // Swyx-like: 100 Trying, 180 Ringing, 200 OK
    pbx.send_to(&reply(&inv, 100, "Trying", None).serialize(), src).await.unwrap();
    pbx.send_to(&reply(&inv, 180, "Ringing", Some("pbxtag1")).serialize(), src).await.unwrap();
    let mut ok = reply(&inv, 200, "OK", Some("pbxtag1"));
    ok.set_header("Contact", &format!("<sip:102@127.0.0.1:{}>", pbx_port));
    ok.set_header("Content-Type", "application/sdp");
    ok.body = pbx_sdp(pbx_rtp_port);
    pbx.send_to(&ok.serialize(), src).await.unwrap();

    // ACK for 2xx with same CSeq number
    let (ack, _) = recv_request(&pbx, "ACK").await;
    assert_eq!(ack.cseq().unwrap(), (inv_cseq, "ACK".to_string()));
    assert!(ack.get_header("To").unwrap().contains("tag=pbxtag1"));

    let call = tokio::time::timeout(TO, dial).await.unwrap().unwrap().expect("dial failed");
    assert_eq!(call.call_id, "cid-out-1");
    assert_eq!(call.remote_tag.as_deref(), Some("pbxtag1"));

    // RTP socket advertised in the SDP offer must be the one used for the call
    let rtp = call.rtp_session.clone().unwrap();
    assert_eq!(rtp.local_port, sdp_port);

    // Ringing event was emitted for the same call id
    let ev = tokio::time::timeout(TO, events.recv()).await.unwrap().unwrap();
    assert!(matches!(ev, SipEvent::CallRinging { ref call_id } if call_id == "cid-out-1"), "{ev:?}");

    // Client sends RTP (PCMA) to the PBX media address from the SDP answer
    let mut buf = vec![0u8; 2048];
    let (len, rtp_src) = tokio::time::timeout(TO, pbx_rtp.recv_from(&mut buf)).await.unwrap().unwrap();
    let pkt = RtpPacket::parse(Bytes::copy_from_slice(&buf[..len])).unwrap();
    assert_eq!(pkt.payload_type, 8);
    assert_eq!(pkt.payload.len(), 160);
    assert_eq!(rtp_src.port(), sdp_port, "RTP must be sent from the advertised port");

    // Hangup -> BYE inside the dialog
    let hc = client.clone();
    let call2 = call.clone();
    let hang = tokio::spawn(async move { hc.hangup(&call2).await });
    let (bye, bsrc) = recv_request(&pbx, "BYE").await;
    assert!(bye.get_header("To").unwrap().contains("tag=pbxtag1"));
    assert!(bye.get_header("From").unwrap().contains(&format!("tag={}", call.local_tag)));
    assert_eq!(bye.get_header("Call-ID"), Some("cid-out-1"));
    pbx.send_to(&reply(&bye, 200, "OK", None).serialize(), bsrc).await.unwrap();
    tokio::time::timeout(TO, hang).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn outbound_call_cancelled_while_ringing() {
    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = pbx.local_addr().unwrap().port();
    let (client, mut events) = SipClient::new(config(pbx_port, free_udp_port())).await.unwrap();
    let client = Arc::new(client);

    let dc = client.clone();
    let dial = tokio::spawn(async move { dc.dial_with_call_id("cid-cancel", "102").await });

    let (inv, src) = recv_request(&pbx, "INVITE").await;
    pbx.send_to(&reply(&inv, 100, "Trying", None).serialize(), src).await.unwrap();
    pbx.send_to(&reply(&inv, 180, "Ringing", Some("t2")).serialize(), src).await.unwrap();

    let ev = tokio::time::timeout(TO, events.recv()).await.unwrap().unwrap();
    assert!(matches!(ev, SipEvent::CallRinging { .. }));

    assert!(client.cancel_outgoing("cid-cancel").await);

    let (cancel, csrc) = recv_request(&pbx, "CANCEL").await;
    assert_eq!(cancel.get_header("Via"), inv.get_header("Via"), "CANCEL must reuse the INVITE branch");
    let (n, _) = inv.cseq().unwrap();
    assert_eq!(cancel.cseq().unwrap(), (n, "CANCEL".to_string()));
    pbx.send_to(&reply(&cancel, 200, "OK", Some("t2")).serialize(), csrc).await.unwrap();
    pbx.send_to(&reply(&inv, 487, "Request Terminated", Some("t2")).serialize(), src).await.unwrap();

    let (ack, _) = recv_request(&pbx, "ACK").await;
    assert_eq!(ack.get_header("Via"), inv.get_header("Via"), "ACK for 487 must reuse the INVITE branch");

    let res = tokio::time::timeout(TO, dial).await.unwrap().unwrap();
    let err = res.expect_err("cancelled call must fail");
    assert!(err.to_string().contains("canceled"), "{err}");
}

#[tokio::test]
async fn outbound_call_busy_reports_reason() {
    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = pbx.local_addr().unwrap().port();
    let (client, _events) = SipClient::new(config(pbx_port, free_udp_port())).await.unwrap();
    let client = Arc::new(client);

    let dc = client.clone();
    let dial = tokio::spawn(async move { dc.dial_with_call_id("cid-busy", "102").await });
    let (inv, src) = recv_request(&pbx, "INVITE").await;
    pbx.send_to(&reply(&inv, 100, "Trying", None).serialize(), src).await.unwrap();
    pbx.send_to(&reply(&inv, 486, "Busy Here", Some("b1")).serialize(), src).await.unwrap();
    let _ = recv_request(&pbx, "ACK").await;
    let err = tokio::time::timeout(TO, dial).await.unwrap().unwrap().expect_err("busy");
    assert!(err.to_string().contains("busy"), "{err}");
}

#[tokio::test]
async fn outbound_call_with_proxy_auth_challenge_after_trying() {
    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = pbx.local_addr().unwrap().port();
    let pbx_rtp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (client, _events) = SipClient::new(config(pbx_port, free_udp_port())).await.unwrap();
    let client = Arc::new(client);

    let dc = client.clone();
    let dial = tokio::spawn(async move { dc.dial_with_call_id("cid-auth", "102").await });

    let (inv1, src) = recv_request(&pbx, "INVITE").await;
    pbx.send_to(&reply(&inv1, 100, "Trying", None).serialize(), src).await.unwrap();
    let mut chal = reply(&inv1, 407, "Proxy Authentication Required", Some("a1"));
    chal.set_header(
        "Proxy-Authenticate",
        "Digest realm=\"127.0.0.1\", nonce=\"n0nce\", opaque=\"op4que\", qop=\"auth\", algorithm=MD5",
    );
    pbx.send_to(&chal.serialize(), src).await.unwrap();
    let (ack1, _) = recv_request(&pbx, "ACK").await;
    assert_eq!(ack1.get_header("Via"), inv1.get_header("Via"));

    let (inv2, src2) = recv_request(&pbx, "INVITE").await;
    let auth = inv2.get_header("Proxy-Authorization").expect("missing Proxy-Authorization");
    assert!(auth.contains("opaque=\"op4que\""));
    assert!(auth.contains("uri=\"sip:102@127.0.0.1\""));
    assert!(inv2.cseq().unwrap().0 > inv1.cseq().unwrap().0);

    let mut ok = reply(&inv2, 200, "OK", Some("a2"));
    ok.set_header("Content-Type", "application/sdp");
    ok.body = pbx_sdp(pbx_rtp.local_addr().unwrap().port());
    pbx.send_to(&ok.serialize(), src2).await.unwrap();
    let _ = recv_request(&pbx, "ACK").await;

    let call = tokio::time::timeout(TO, dial).await.unwrap().unwrap().unwrap();
    assert_eq!(call.remote_tag.as_deref(), Some("a2"));
    if let Some(r) = call.rtp_session {
        r.stop();
    }
}

fn incoming_invite(call_id: &str, client_port: u16, rtp_port: u16) -> SipMessage {
    let mut inv = SipMessage::new_request("INVITE", &format!("sip:%7bguid%7d@127.0.0.1:{client_port}"));
    inv.set_header("Via", "SIP/2.0/UDP 127.0.0.1:5060;branch=z9hG4bKin1");
    inv.set_header("From", "\"Musterfrau E. 102\" <sip:102@127.0.0.1>;tag=caller102");
    inv.set_header("To", "<sip:101@127.0.0.1>");
    inv.set_header("Call-ID", call_id);
    inv.set_header("CSeq", "7 INVITE");
    inv.set_header("Contact", "<sip:102@127.0.0.1:5060>");
    inv.set_header("Content-Type", "application/sdp");
    inv.body = format!(
        "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\n\
         m=audio {rtp_port} RTP/AVP 111 0 8 101\r\na=rtpmap:111 opus/48000/2\r\na=rtpmap:101 telephone-event/8000\r\n"
    )
    .into_bytes();
    inv
}

#[tokio::test]
async fn incoming_call_answer_reinvite_and_retransmissions() {
    let client_port = free_udp_port();
    let (client, mut events) = SipClient::new(config(5060, client_port)).await.unwrap();
    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_rtp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target: std::net::SocketAddr = format!("127.0.0.1:{client_port}").parse().unwrap();

    let inv = incoming_invite("cid-in-1", client_port, pbx_rtp.local_addr().unwrap().port());
    pbx.send_to(&inv.serialize(), target).await.unwrap();
    let (ringing, _) = recv_msg(&pbx).await;
    assert_eq!(ringing.status_code(), Some(180));
    let tag180 = ringing.to_tag().expect("180 must carry a To-tag");

    // INVITE retransmission -> 180 again, but NO second IncomingCall event
    pbx.send_to(&inv.serialize(), target).await.unwrap();
    let (ringing2, _) = recv_msg(&pbx).await;
    assert_eq!(ringing2.status_code(), Some(180));
    assert_eq!(ringing2.to_tag().as_deref(), Some(tag180.as_str()));

    let ev = tokio::time::timeout(TO, events.recv()).await.unwrap().unwrap();
    assert!(matches!(ev, SipEvent::IncomingCall { ref call_id, .. } if call_id == "cid-in-1"));
    assert!(
        tokio::time::timeout(Duration::from_millis(300), events.recv()).await.is_err(),
        "retransmission must not raise a second IncomingCall"
    );

    let call = client.answer_incoming_call("cid-in-1").await.unwrap();
    assert_eq!(call.target_number, "102");
    let (ok, _) = recv_msg(&pbx).await;
    assert_eq!(ok.status_code(), Some(200));
    assert_eq!(ok.to_tag().as_deref(), Some(tag180.as_str()), "200 OK must reuse the 180 To-tag");
    let body = String::from_utf8_lossy(&ok.body).to_string();
    // Answer picks the highest-quality supported codec offered by the peer:
    // Opus (PT 111) when libopus is available, otherwise PCMU (PT 0).
    if crate::rtp::is_opus_available() {
        assert!(body.contains("RTP/AVP 111 101"), "{body}");
        assert!(body.contains("a=rtpmap:111 opus/48000/2"), "{body}");
    } else {
        assert!(body.contains("RTP/AVP 0 101"), "{body}");
        assert!(!body.contains("opus"));
    }

    // ACK stops 200 retransmissions
    let mut ack = SipMessage::new_request("ACK", &format!("sip:x@127.0.0.1:{client_port}"));
    ack.set_header("Via", "SIP/2.0/UDP 127.0.0.1:5060;branch=z9hG4bKack1");
    ack.set_header("From", inv.get_header("From").unwrap());
    ack.set_header("To", ok.get_header("To").unwrap());
    ack.set_header("Call-ID", "cid-in-1");
    ack.set_header("CSeq", "7 ACK");
    pbx.send_to(&ack.serialize(), target).await.unwrap();

    // re-INVITE from the PBX moving media to a new port
    let new_rtp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut reinv = incoming_invite("cid-in-1", client_port, new_rtp.local_addr().unwrap().port());
    reinv.set_header("To", ok.get_header("To").unwrap());
    reinv.set_header("CSeq", "8 INVITE");
    reinv.set_header("Via", "SIP/2.0/UDP 127.0.0.1:5060;branch=z9hG4bKreinv");
    pbx.send_to(&reinv.serialize(), target).await.unwrap();
    let resp = loop {
        let (m, _) = recv_msg(&pbx).await;
        if m.cseq().map(|(n, _)| n) == Some(8) {
            break m;
        }
    };
    assert_eq!(resp.status_code(), Some(200));
    assert!(String::from_utf8_lossy(&resp.body).contains("m=audio"));

    // RTP now flows to the new address
    let mut buf = vec![0u8; 2048];
    let got = tokio::time::timeout(TO, new_rtp.recv_from(&mut buf)).await;
    assert!(got.is_ok(), "RTP must follow the re-INVITE");

    // Local hangup sends BYE with swapped From/To
    let hang_call = call.clone();
    let client = Arc::new(client);
    let hc = client.clone();
    let hang = tokio::spawn(async move { hc.hangup(&hang_call).await });
    // BYE goes to the configured server (port 5060) - not observable here, just ensure no panic
    let _ = tokio::time::timeout(Duration::from_secs(10), hang).await;
    assert!(call.local_header.contains(&format!("tag={tag180}")));
    assert!(call.remote_header.contains("tag=caller102"));
    assert_eq!(call.remote_target, "sip:102@127.0.0.1:5060");
}

#[tokio::test]
async fn incoming_call_cancelled_by_caller() {
    let client_port = free_udp_port();
    let (_client, mut events) = SipClient::new(config(5060, client_port)).await.unwrap();
    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target: std::net::SocketAddr = format!("127.0.0.1:{client_port}").parse().unwrap();

    let inv = incoming_invite("cid-in-cancel", client_port, 40000);
    pbx.send_to(&inv.serialize(), target).await.unwrap();
    let (ringing, _) = recv_msg(&pbx).await;
    let tag = ringing.to_tag().unwrap();
    let _ = events.recv().await;

    let mut cancel = SipMessage::new_request("CANCEL", "sip:x@127.0.0.1");
    cancel.set_header("Via", inv.get_header("Via").unwrap());
    cancel.set_header("From", inv.get_header("From").unwrap());
    cancel.set_header("To", inv.get_header("To").unwrap());
    cancel.set_header("Call-ID", "cid-in-cancel");
    cancel.set_header("CSeq", "7 CANCEL");
    cancel.set_header("Reason", "SIP;cause=200;text=\"Call completed elsewhere\"");
    pbx.send_to(&cancel.serialize(), target).await.unwrap();

    let mut got_200 = false;
    let mut got_487 = false;
    for _ in 0..2 {
        let (m, _) = recv_msg(&pbx).await;
        match m.status_code() {
            Some(200) => got_200 = true,
            Some(487) => {
                got_487 = true;
                assert_eq!(m.to_tag().as_deref(), Some(tag.as_str()));
                assert_eq!(m.cseq().unwrap(), (7, "INVITE".to_string()));
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(got_200 && got_487);
    let ev = tokio::time::timeout(TO, events.recv()).await.unwrap().unwrap();
    assert!(matches!(ev, SipEvent::CallEnded { ref reason, .. } if reason == "Answered elsewhere"), "{ev:?}");
}

#[test]
fn parser_keeps_all_via_headers_and_expands_compact_form() {
    let raw = b"INVITE sip:a@b SIP/2.0\r\nv: SIP/2.0/UDP 1.1.1.1;branch=z9hG4bK1\r\nVia: SIP/2.0/UDP 2.2.2.2;branch=z9hG4bK2\r\ni: abc\r\nl: 4\r\n\r\nbodyEXTRA";
    let m = SipMessage::parse(raw).unwrap();
    assert_eq!(
        m.get_header("Via"),
        Some("SIP/2.0/UDP 1.1.1.1;branch=z9hG4bK1, SIP/2.0/UDP 2.2.2.2;branch=z9hG4bK2")
    );
    assert_eq!(m.call_id(), Some("abc"));
    assert_eq!(m.body, b"body");
}

#[tokio::test]
async fn swyx_outgoing_invite_uses_realm_ppi_sendingcomplete_and_x_ippbx_headers() {
    use super::client::SwyxLineContext;
    use super::message::SipMessageType;

    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_rtp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = pbx.local_addr().unwrap().port();
    let client_port = free_udp_port();

    let mut cfg = config(pbx_port, client_port);
    cfg.realm = "SWYXPBX01".into();
    let (client, _events) = SipClient::new(cfg).await.unwrap();
    client.set_swyx_context(SwyxLineContext {
        own_extension: "101".into(),
        display_name: Some("Mustermann M. 101".into()),
        user_id: 42,
        site_id: 1,
    });
    let client = Arc::new(client);

    // 1. REGISTER uses sip:<server_ip>:<server_port> as Request-URI and @SWYXPBX01 in To/From
    // Note: register_with_expiry returns granted seconds; register() wraps it
    let c_reg = client.clone();
    let reg_task = tokio::spawn(async move { c_reg.register_with_expiry(3600).await });
    let (reg, src) = recv_request(&pbx, "REGISTER").await;
    assert_eq!(
        reg.msg_type,
        SipMessageType::Request {
            method: "REGISTER".into(),
            uri: format!("sip:127.0.0.1:{pbx_port}"),
        }
    );
    assert!(reg.get_header("To").unwrap().ends_with("@SWYXPBX01>"));
    let mut reg_ok = reply(&reg, 200, "OK", Some("rtag"));
    // Simulate SwyxServer returning multiple Contact headers (an older TCP CSTA binding first, our UDP binding second)
    let raw_reg_ok = format!(
        "SIP/2.0 200 OK\r\nVia: {}\r\nFrom: {}\r\nTo: {}\r\nCall-ID: {}\r\nCSeq: {}\r\n\
         Contact: <sip:%7bother%7d@127.0.0.1:65007;transport=tcp>;expires=83\r\n\
         Contact: {};expires=120\r\nContent-Length: 0\r\n\r\n",
        reg_ok.get_header("Via").unwrap(),
        reg_ok.get_header("From").unwrap(),
        reg_ok.get_header("To").unwrap(),
        reg_ok.get_header("Call-ID").unwrap(),
        reg_ok.get_header("CSeq").unwrap(),
        reg.get_header("Contact").unwrap(),
    );
    let _ = &mut reg_ok;
    pbx.send_to(raw_reg_ok.as_bytes(), src).await.unwrap();
    let granted = tokio::time::timeout(TO, reg_task).await.unwrap().unwrap().unwrap();
    assert_eq!(granted, 120, "must extract expires=120 from the second Contact header");

    // 2. SUBSCRIBE Event: x-ippbx + NOTIFY Event: x-ippbx
    let c_sub = client.clone();
    let sub_task = tokio::spawn(async move { c_sub.subscribe_swyx_events(3600).await });
    let (sub, src_sub) = recv_request(&pbx, "SUBSCRIBE").await;
    assert_eq!(sub.get_header("Event"), Some("x-ippbx"));
    assert!(sub.get_header("To").unwrap().ends_with("@SWYXPBX01>"));
    let mut sub_ok = reply(&sub, 200, "OK", Some("subtag"));
    sub_ok.set_header("Event", "x-ippbx");
    pbx.send_to(&sub_ok.serialize(), src_sub).await.unwrap();
    tokio::time::timeout(TO, sub_task).await.unwrap().unwrap().unwrap();

    // 3. Outgoing INVITE to 102 carries SwyxWare SIP headers & handles 407 challenge
    let c_dial = client.clone();
    let dial_task = tokio::spawn(async move { c_dial.dial_with_call_id("swyx-out-102", "102").await });
    let (inv1, src_inv1) = recv_request(&pbx, "INVITE").await;
    let expected_ruri = format!("sip:102@127.0.0.1:{pbx_port}");
    assert_eq!(
        inv1.msg_type,
        SipMessageType::Request {
            method: "INVITE".into(),
            uri: expected_ruri.clone(),
        }
    );
    assert_eq!(
        inv1.get_header("To"),
        Some("<sip:102@SWYXPBX01;user=phone;x-sendingcomplete>")
    );
    assert!(inv1.get_header("From").unwrap().contains("@SWYXPBX01>;tag="));
    assert_eq!(
        inv1.get_header("P-Preferred-Identity"),
        Some("\"Mustermann M. 101\" <sip:101@SWYXPBX01;user=phone>")
    );
    assert_eq!(inv1.get_header("P-Early-Media"), Some("supported"));
    assert_eq!(inv1.get_header("X-IPPBXCallType"), Some("0"));
    assert_eq!(inv1.get_header("X-IPPBXOrigUserID"), Some("42"));
    assert_eq!(inv1.get_header("X-IPPBXOrigSiteID"), Some("1"));
    let wire_inv1 = String::from_utf8(inv1.serialize()).unwrap();
    for exact_hdr in [
        "P-Preferred-Identity: \"Mustermann M. 101\" <sip:101@SWYXPBX01;user=phone>\r\n",
        "P-Early-Media: supported\r\n",
        "X-IPPBXCallType: 0\r\n",
        "X-IPPBXOrigUserID: 42\r\n",
        "X-IPPBXOrigSiteID: 1\r\n",
    ] {
        assert!(wire_inv1.contains(exact_hdr), "missing exact wire header {exact_hdr:?} in:\n{wire_inv1}");
    }

    let mut ch = reply(&inv1, 407, "Proxy Authentication Required", Some("ch102"));
    ch.set_header(
        "Proxy-Authenticate",
        "Digest realm=\"SWYXPBX01\", nonce=\"n102\", qop=\"auth\"",
    );
    pbx.send_to(&ch.serialize(), src_inv1).await.unwrap();
    let _ = recv_request(&pbx, "ACK").await;

    let (inv2, src_inv2) = recv_request(&pbx, "INVITE").await;
    let pauth = inv2.get_header("Proxy-Authorization").unwrap();
    assert!(
        pauth.contains(&format!("uri=\"{expected_ruri}\"")),
        "Digest URI must match INVITE Request-URI: {pauth}"
    );

    let mut ok = reply(&inv2, 200, "OK", Some("swyx102"));
    ok.set_header("Contact", &format!("<sip:102@127.0.0.1:{pbx_port}>"));
    ok.set_header("Content-Type", "application/sdp");
    ok.body = pbx_sdp(pbx_rtp.local_addr().unwrap().port());
    pbx.send_to(&ok.serialize(), src_inv2).await.unwrap();
    let _ = recv_request(&pbx, "ACK").await;

    let call = tokio::time::timeout(TO, dial_task).await.unwrap().unwrap().unwrap();
    if let Some(r) = call.rtp_session {
        r.stop();
    }
}

#[tokio::test]
async fn swyx_incoming_invite_resolves_caller_ext_and_called_group_while_preserving_wire_dialog() {
    use super::client::SwyxLineContext;

    let client_port = free_udp_port();
    let mut cfg = config(5060, client_port);
    cfg.realm = "SWYXPBX01".into();
    let (client, mut events) = SipClient::new(cfg).await.unwrap();
    client.set_swyx_context(SwyxLineContext {
        own_extension: "101".into(),
        display_name: Some("Mustermann M. 101".into()),
        user_id: 42,
        site_id: 1,
    });

    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_rtp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target: std::net::SocketAddr = format!("127.0.0.1:{client_port}").parse().unwrap();

    let wire_from = "\"Musterfrau E. 102\" <sip:%7bpeer-guid%7d@SWYXPBX01;x-ippbx-ext=102>;tag=swyxin1";
    let wire_to = "<sip:%7b11111111-0000-0000-0000-000000000001%7d@SWYXPBX01>";
    let mut inv = incoming_invite("cid-swyx-in", client_port, pbx_rtp.local_addr().unwrap().port());
    inv.set_header("From", wire_from);
    inv.set_header("To", wire_to);
    inv.set_header("X-IPPBXCalledExtension", "200");
    inv.set_header("X-IPPBXCalledName", "Support");

    pbx.send_to(&inv.serialize(), target).await.unwrap();
    let (ringing, _) = recv_msg(&pbx).await;
    assert_eq!(ringing.status_code(), Some(180));
    assert_eq!(ringing.get_header("From"), Some(wire_from));
    assert!(ringing.get_header("To").unwrap().starts_with(wire_to));

    let ev = tokio::time::timeout(TO, events.recv()).await.unwrap().unwrap();
    match ev {
        SipEvent::IncomingCall { from, to, .. } => {
            assert_eq!(from, "\"Musterfrau E. 102\" <sip:102@SWYXPBX01>");
            assert_eq!(to, "\"Support\" <sip:200@SWYXPBX01>");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let call = client.answer_incoming_call("cid-swyx-in").await.unwrap();
    assert_eq!(call.target_number, "102");
    let (ok, _) = recv_msg(&pbx).await;
    assert_eq!(ok.status_code(), Some(200));
    assert_eq!(ok.get_header("From"), Some(wire_from));
    assert!(ok.get_header("To").unwrap().starts_with(wire_to));
    if let Some(ref r) = call.rtp_session {
        r.stop();
    }
}

#[tokio::test]
async fn swyx_cti_xml_control_message_is_acknowledged_but_not_treated_as_chat() {
    let client_port = free_udp_port();
    let mut cfg = config(5060, client_port);
    cfg.realm = "SWYXPBX01".into();
    let (_client, mut events) = SipClient::new(cfg).await.unwrap();

    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target: std::net::SocketAddr = format!("127.0.0.1:{client_port}").parse().unwrap();

    // 1. Send exact Swyx CTI pairing release XML MESSAGE -> must get 200 OK, NO chat event!
    let mut cti_msg = SipMessage::new_request(
        "MESSAGE",
        &format!("sip:%7B22222222-3333-4444-8555-666666666666%7D@127.0.0.1:{client_port};transport=udp"),
    );
    cti_msg.set_header("Via", "SIP/2.0/UDP 127.0.0.1:5060;branch=z9hG4bKcti1");
    cti_msg.set_header(
        "From",
        "<sip:%7B22222222-3333-4444-8555-666666666666%7D@SWYXPBX01>;tag=0677956b",
    );
    cti_msg.set_header(
        "To",
        "<sip:%7B22222222-3333-4444-8555-666666666666%7D@SWYXPBX01>",
    );
    cti_msg.set_header("Call-ID", "cti-pairing-release-1");
    cti_msg.set_header("CSeq", "1 MESSAGE");
    cti_msg.set_header("Content-Type", "application/x-ippbxcti+xml;charset=utf-8");
    cti_msg.body = br#"<?xml version="1.0" encoding="UTF-16" standalone="no" ?><messages><CtiPairingRelease/></messages>"#.to_vec();

    pbx.send_to(&cti_msg.serialize(), target).await.unwrap();
    let (ok, _) = recv_msg(&pbx).await;
    assert_eq!(ok.status_code(), Some(200));

    // 2. Follow with a real plain-text chat MESSAGE -> must arrive as the VERY NEXT event!
    let mut txt_msg = SipMessage::new_request("MESSAGE", &format!("sip:101@127.0.0.1:{client_port}"));
    txt_msg.set_header("Via", "SIP/2.0/UDP 127.0.0.1:5060;branch=z9hG4bKtxt2");
    txt_msg.set_header("From", "\"Musterfrau E. 102\" <sip:102@SWYXPBX01>;tag=txt2");
    txt_msg.set_header("To", "<sip:101@SWYXPBX01>");
    txt_msg.set_header("Call-ID", "chat-msg-2");
    txt_msg.set_header("CSeq", "2 MESSAGE");
    txt_msg.set_header("Content-Type", "text/plain;charset=utf-8");
    txt_msg.body = b"Hallo Max!".to_vec();

    pbx.send_to(&txt_msg.serialize(), target).await.unwrap();
    let (ok2, _) = recv_msg(&pbx).await;
    assert_eq!(ok2.status_code(), Some(200));

    let ev = tokio::time::timeout(TO, events.recv()).await.unwrap().unwrap();
    match ev {
        SipEvent::IncomingMessage { from, content } => {
            assert!(from.contains("102"));
            assert_eq!(content, "Hallo Max!");
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[tokio::test]
async fn outbound_call_negotiates_g722_hd_voice_with_rfc3551_timestamps() {
    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = pbx.local_addr().unwrap().port();
    let pbx_rtp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_rtp_port = pbx_rtp.local_addr().unwrap().port();

    let (client, _events) = SipClient::new(config(pbx_port, free_udp_port())).await.unwrap();
    let client = Arc::new(client);

    let dial_client = client.clone();
    let dial = tokio::spawn(async move { dial_client.dial_with_call_id("cid-g722-1", "102").await });

    let (inv, src) = recv_request(&pbx, "INVITE").await;
    let mut ok = reply(&inv, 200, "OK", Some("swyxg722"));
    ok.set_header("Contact", &format!("<sip:102@127.0.0.1:{pbx_port}>"));
    ok.set_header("Content-Type", "application/sdp");
    // SwyxWare-style SDP: lists G.722 (PT 9) alongside PCMA/PCMU/G729
    ok.body = format!(
        "v=0\r\n\
         o=- 1 1 IN IP4 127.0.0.1\r\n\
         s=SwyxServer\r\n\
         c=IN IP4 127.0.0.1\r\n\
         t=0 0\r\n\
         m=audio {pbx_rtp_port} RTP/AVP 8 0 9 18 101\r\n\
         a=rtpmap:8 PCMA/8000\r\n\
         a=rtpmap:0 PCMU/8000\r\n\
         a=rtpmap:9 G722/8000\r\n\
         a=rtpmap:101 telephone-event/8000\r\n\
         a=sendrecv\r\n"
    )
    .into_bytes();
    pbx.send_to(&ok.serialize(), src).await.unwrap();

    let (_ack, _) = recv_request(&pbx, "ACK").await;
    let call = tokio::time::timeout(TO, dial).await.unwrap().unwrap().expect("dial failed");

    // Receive two consecutive RTP packets and verify G.722 PT 9, 160-byte payload,
    // and RFC 3551 section 4.5.2 timestamp step (+160 per 20 ms frame).
    let mut buf = vec![0u8; 2048];
    let (len1, _) = tokio::time::timeout(TO, pbx_rtp.recv_from(&mut buf)).await.unwrap().unwrap();
    let pkt1 = RtpPacket::parse(Bytes::copy_from_slice(&buf[..len1])).unwrap();
    let (len2, _) = tokio::time::timeout(TO, pbx_rtp.recv_from(&mut buf)).await.unwrap().unwrap();
    let pkt2 = RtpPacket::parse(Bytes::copy_from_slice(&buf[..len2])).unwrap();

    assert_eq!(pkt1.payload_type, 9, "must negotiate G.722 HD-Voice over PCMA/PCMU");
    assert_eq!(pkt2.payload_type, 9);
    assert_eq!(pkt1.payload.len(), 160);
    assert_eq!(pkt2.payload.len(), 160);
    assert_eq!(pkt2.sequence_number, pkt1.sequence_number.wrapping_add(1));
    assert_eq!(
        pkt2.timestamp.wrapping_sub(pkt1.timestamp),
        160,
        "G.722 RTP clock rate must be 8000 Hz (+160 per 20ms) per RFC 3551"
    );

    let hang_client = client.clone();
    let hang = tokio::spawn(async move { hang_client.hangup(&call).await });
    let (bye, bye_src) = recv_request(&pbx, "BYE").await;
    pbx.send_to(&reply(&bye, 200, "OK", Some("swyxg722")).serialize(), bye_src).await.unwrap();
    tokio::time::timeout(TO, hang).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn outbound_call_negotiates_opus_fullband_when_available() {
    if !crate::rtp::is_opus_available() {
        return;
    }

    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = pbx.local_addr().unwrap().port();
    let pbx_rtp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_rtp_port = pbx_rtp.local_addr().unwrap().port();

    let (client, _events) = SipClient::new(config(pbx_port, free_udp_port())).await.unwrap();
    let client = Arc::new(client);

    let dial_client = client.clone();
    let dial = tokio::spawn(async move { dial_client.dial_with_call_id("cid-opus-1", "102").await });

    let (inv, src) = recv_request(&pbx, "INVITE").await;
    let mut ok = reply(&inv, 200, "OK", Some("pbxopus"));
    ok.set_header("Contact", &format!("<sip:102@127.0.0.1:{pbx_port}>"));
    ok.set_header("Content-Type", "application/sdp");
    // PBX selects Opus using dynamic PT 106
    ok.body = format!(
        "v=0\r\n\
         o=- 1 1 IN IP4 127.0.0.1\r\n\
         s=OpusPBX\r\n\
         c=IN IP4 127.0.0.1\r\n\
         t=0 0\r\n\
         m=audio {pbx_rtp_port} RTP/AVP 106 9 8 102\r\n\
         a=rtpmap:106 opus/48000/2\r\n\
         a=fmtp:106 minptime=10;useinbandfec=1\r\n\
         a=rtpmap:9 G722/8000\r\n\
         a=rtpmap:8 PCMA/8000\r\n\
         a=rtpmap:102 telephone-event/48000\r\n\
         a=sendrecv\r\n"
    )
    .into_bytes();
    pbx.send_to(&ok.serialize(), src).await.unwrap();

    let (_ack, _) = recv_request(&pbx, "ACK").await;
    let call = tokio::time::timeout(TO, dial).await.unwrap().unwrap().expect("dial failed");

    let mut buf = vec![0u8; 2048];
    let (len1, _) = tokio::time::timeout(TO, pbx_rtp.recv_from(&mut buf)).await.unwrap().unwrap();
    let pkt1 = RtpPacket::parse(Bytes::copy_from_slice(&buf[..len1])).unwrap();
    let (len2, _) = tokio::time::timeout(TO, pbx_rtp.recv_from(&mut buf)).await.unwrap().unwrap();
    let pkt2 = RtpPacket::parse(Bytes::copy_from_slice(&buf[..len2])).unwrap();

    assert_eq!(pkt1.payload_type, 106, "must use peer's dynamic Opus PT");
    assert_eq!(pkt2.payload_type, 106);
    assert!(!pkt1.payload.is_empty());
    assert_eq!(pkt2.sequence_number, pkt1.sequence_number.wrapping_add(1));
    assert_eq!(
        pkt2.timestamp.wrapping_sub(pkt1.timestamp),
        960,
        "Opus RTP clock rate must be 48000 Hz (+960 per 20ms) per RFC 7587"
    );

    // Payload must decode cleanly with OpusDecoder to a 20 ms 48 kHz frame (960 samples)
    let mut dec = crate::rtp::OpusDecoder::new().expect("OpusDecoder");
    let decoded = dec.decode(&pkt1.payload).expect("valid Opus frame");
    assert_eq!(decoded.len(), 960);

    let hang_client = client.clone();
    let hang = tokio::spawn(async move { hang_client.hangup(&call).await });
    let (bye, bye_src) = recv_request(&pbx, "BYE").await;
    pbx.send_to(&reply(&bye, 200, "OK", Some("pbxopus")).serialize(), bye_src).await.unwrap();
    tokio::time::timeout(TO, hang).await.unwrap().unwrap().unwrap();
}

// =========================================================================
// Universal SIP Loopback Tests: TCP, TLS (SIPS), SDES-SRTP, NAT, IPv6
// =========================================================================

// Throwaway self-signed ECDSA P-256 certificate (CN=localhost) strictly for loopback tests.
const TEST_TLS_CERT_B64: &str = "MIIBXDCCAQKgAwIBAgIUPks5ORcxy7Iv2zsGyVQNv881QvQwCgYIKoZIzj0EAwIwFDESMBAGA1UEAwwJbG9jYWxob3N0MB4XDTI2MTIwMTE0MDEyNFoXDTM2MTEyODE0MDEyNFowFDESMBAGA1UEAwwJbG9jYWxob3N0MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEj/orb4faZS6XSzPypk1TeCFjwLifsMa4XV+Wa0vbJ/YGmJP3PGwpXSYWStMRPCQaLe0jeLDsz8wLhU0I9hs0TKMyMDAwHQYDVR0OBBYEFP7QSypxSxdyAFOv1gVgj0IwFYd9MA8GA1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSAAwRQIhANk1ysyg07dYjCOuR+rhv4WSq2pwU15n46Cq1HPPUdSGAiBjYDYlBVXwxGhY2GDwP0fsb5iHl9Kx7yW5pN2VaggbMQ==";
const TEST_TLS_KEY_B64: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgz2bBrtyZ3ALBePe8/NKDc1THUKGdBD0+L3UojvhdltahRANCAASP+itvh9plLpdLM/KmTVN4IWPAuJ+wxrhdX5ZrS9sn9gaYk/c8bCldJhZK0xE8JBot7SN4sOzPzAuFTQj2GzRM";

async fn stream_read_sip<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    framer: &mut super::transport::SipStreamFramer,
) -> SipMessage {
    use tokio::io::AsyncReadExt;
    let mut tmp = [0u8; 4096];
    loop {
        if let Some(raw) = framer.next_message().unwrap() {
            return SipMessage::parse(&raw).unwrap();
        }
        let n = tokio::time::timeout(TO, reader.read(&mut tmp))
            .await
            .expect("timeout waiting for stream SIP message")
            .unwrap();
        assert!(n > 0, "unexpected EOF on mock SIP stream");
        framer.push(&tmp[..n]);
    }
}

fn build_test_tls_acceptor() -> tokio_rustls::TlsAcceptor {
    use base64::Engine;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

    let cert_der = base64::engine::general_purpose::STANDARD
        .decode(TEST_TLS_CERT_B64)
        .unwrap();
    let key_der = base64::engine::general_purpose::STANDARD
        .decode(TEST_TLS_KEY_B64)
        .unwrap();

    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server_cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert_der)],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der)),
        )
        .unwrap();
    tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg))
}

#[tokio::test]
async fn tcp_register_sha256_auth_username_record_route_and_call() {
    use super::transport::{SipStreamFramer, SipTransportKind};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = listener.local_addr().unwrap().port();
    let pbx_rtp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_rtp_port = pbx_rtp.local_addr().unwrap().port();

    let server_task = tokio::spawn(async move {
        let (mut stream, _) = tokio::time::timeout(TO, listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut framer = SipStreamFramer::new();

        // 1. Initial REGISTER -> verify TCP Via/Contact and challenge with SHA-256
        let reg1 = stream_read_sip(&mut stream, &mut framer).await;
        assert_eq!(reg1.method(), Some("REGISTER"));
        assert!(reg1.get_header("Via").unwrap().starts_with("SIP/2.0/TCP "));
        assert!(reg1.get_header("Contact").unwrap().contains(";transport=tcp"));
        let mut ch = reply(&reg1, 401, "Unauthorized", Some("tcp1"));
        ch.set_header(
            "WWW-Authenticate",
            "Digest realm=\"tel.example.de\", nonce=\"nsha256\", qop=\"auth\", algorithm=SHA-256",
        );
        stream.write_all(&ch.serialize()).await.unwrap();

        // 2. Authenticated REGISTER -> verify separate auth_username & SHA-256
        let reg2 = stream_read_sip(&mut stream, &mut framer).await;
        assert_eq!(reg2.method(), Some("REGISTER"));
        let auth = reg2.get_header("Authorization").expect("Authorization header");
        assert!(auth.contains("username=\"auth-id-telekom\""), "{auth}");
        assert!(auth.contains("algorithm=SHA-256"), "{auth}");
        assert!(reg2.get_header("From").unwrap().contains("sip:+4930123456@tel.example.de"));
        let ok_reg = reply(&reg2, 200, "OK", Some("tcp1"));
        stream.write_all(&ok_reg.serialize()).await.unwrap();

        // 3. Outgoing INVITE over TCP -> reply 200 OK with two Record-Route headers
        let inv = stream_read_sip(&mut stream, &mut framer).await;
        assert_eq!(inv.method(), Some("INVITE"));
        let mut ok_inv = reply(&inv, 200, "OK", Some("tcpcall"));
        ok_inv.set_header("Contact", &format!("<sip:200@127.0.0.1:{pbx_port};transport=tcp>"));
        ok_inv.set_header(
            "Record-Route",
            "<sip:edge.example.de;lr>, <sip:core.example.de;lr>",
        );
        ok_inv.set_header("Content-Type", "application/sdp");
        ok_inv.body = pbx_sdp(pbx_rtp_port);
        stream.write_all(&ok_inv.serialize()).await.unwrap();

        // 4. ACK must carry reversed Route set (RFC 3261 §12.1.2)
        let ack = stream_read_sip(&mut stream, &mut framer).await;
        assert_eq!(ack.method(), Some("ACK"));
        assert_eq!(
            ack.get_header("Route"),
            Some("<sip:core.example.de;lr>, <sip:edge.example.de;lr>")
        );

        // 5. BYE must also carry reversed Route set
        let bye = stream_read_sip(&mut stream, &mut framer).await;
        assert_eq!(bye.method(), Some("BYE"));
        assert_eq!(
            bye.get_header("Route"),
            Some("<sip:core.example.de;lr>, <sip:edge.example.de;lr>")
        );
        stream.write_all(&reply(&bye, 200, "OK", Some("tcpcall")).serialize()).await.unwrap();
    });

    let cfg = SipConfig {
        server_ip: "127.0.0.1".into(),
        server_port: pbx_port,
        username: "+4930123456".into(),
        password: "supersecret".into(),
        realm: "tel.example.de".into(),
        local_ip: "127.0.0.1".into(),
        local_port: 0,
        swyx_compat: false,
        transport: SipTransportKind::Tcp,
        auth_username: Some("auth-id-telekom".into()),
        ..Default::default()
    };
    let (client, _events) = SipClient::new(cfg).await.unwrap();
    let client = Arc::new(client);

    client.register(3600).await.expect("TCP SHA-256 register failed");
    assert!(client.is_registered());

    let call = client.dial_with_call_id("cid-tcp-1", "200").await.expect("TCP dial failed");
    assert_eq!(
        call.route_set,
        vec![
            "<sip:core.example.de;lr>".to_string(),
            "<sip:edge.example.de;lr>".to_string(),
        ]
    );

    let mut rtp_buf = vec![0u8; 2048];
    let (len, _) = tokio::time::timeout(TO, pbx_rtp.recv_from(&mut rtp_buf))
        .await
        .unwrap()
        .unwrap();
    let pkt = RtpPacket::parse(Bytes::copy_from_slice(&rtp_buf[..len])).unwrap();
    assert_eq!(pkt.payload_type, 8);

    client.hangup(&call).await.unwrap();
    server_task.await.unwrap();
}

#[tokio::test]
async fn tls_sips_rejects_untrusted_cert_by_default() {
    use super::transport::SipTransportKind;
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = listener.local_addr().unwrap().port();
    let acceptor = build_test_tls_acceptor();

    let server = tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let _ = acceptor.accept(stream).await;
        }
    });

    let cfg = SipConfig {
        server_ip: "127.0.0.1".into(),
        server_port: pbx_port,
        username: "alice".into(),
        password: "secret".into(),
        realm: "localhost".into(),
        local_ip: "127.0.0.1".into(),
        local_port: 0,
        transport: SipTransportKind::Tls,
        tls_allow_invalid_certs: false, // STRICT default!
        ..Default::default()
    };
    let err = SipClient::new(cfg).await.err().expect("self-signed cert must be rejected by default");
    assert!(err.to_string().contains("TLS"), "{err}");
    let _ = server.await;
}

#[tokio::test]
async fn tls_sips_sdes_srtp_encrypted_call_symmetric_rtp_and_hold() {
    use super::sdp::SdpSession;
    use super::transport::{SipStreamFramer, SipTransportKind};
    use crate::rtp::{SdesCryptoAttribute, SrtpContext, SrtpMode};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = listener.local_addr().unwrap().port();
    let pbx_rtp_sdp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_rtp_alt = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_rtp_sdp_port = pbx_rtp_sdp.local_addr().unwrap().port();
    let acceptor = build_test_tls_acceptor();

    let server_task = tokio::spawn(async move {
        let (tcp, _) = tokio::time::timeout(TO, listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut tls = tokio::time::timeout(TO, acceptor.accept(tcp))
            .await
            .unwrap()
            .unwrap();
        let mut framer = SipStreamFramer::new();

        // 1. Outgoing INVITE over TLS must automatically offer RTP/SAVP + a=crypto:
        let inv = stream_read_sip(&mut tls, &mut framer).await;
        assert_eq!(inv.method(), Some("INVITE"));
        assert!(inv.get_header("Via").unwrap().starts_with("SIP/2.0/TLS "));
        assert!(inv.get_header("Contact").unwrap().contains(";transport=tls"));

        let offer_sdp_str = String::from_utf8_lossy(&inv.body).to_string();
        assert!(offer_sdp_str.contains("RTP/SAVP"), "{offer_sdp_str}");
        let offer = SdpSession::parse_answer(&offer_sdp_str).unwrap();
        assert!(offer.is_srtp);
        let client_crypto = offer.crypto_attrs.first().expect("client a=crypto:").clone();
        let client_rtp_addr = std::net::SocketAddr::new(
            offer.remote_ip.unwrap(),
            offer.remote_port.unwrap(),
        );

        // 2. Reply 200 OK with peer's own SRTP key/salt
        let peer_crypto = SdesCryptoAttribute::generate(client_crypto.tag, client_crypto.suite);
        let answer_sdp = format!(
            "v=0\r\no=TlsPbx 1 1 IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\n\
             m=audio {pbx_rtp_sdp_port} RTP/SAVP 8 101\r\n\
             a=rtpmap:8 PCMA/8000\r\na=rtpmap:101 telephone-event/8000\r\n\
             {}\r\na=sendrecv\r\n",
            peer_crypto.to_sdp_line()
        );
        let mut ok = reply(&inv, 200, "OK", Some("tlssrtp1"));
        ok.set_header("Contact", &format!("<sip:300@127.0.0.1:{pbx_port};transport=tls>"));
        ok.set_header("Content-Type", "application/sdp");
        ok.body = answer_sdp.into_bytes();
        tls.write_all(&ok.serialize()).await.unwrap();

        let ack = stream_read_sip(&mut tls, &mut framer).await;
        assert_eq!(ack.method(), Some("ACK"));

        // 3. Receive actual SRTP packet from client and verify HMAC-SHA1-80 + AES-128-CM decryption!
        let mut srtp_rx = SrtpContext::from_crypto(&client_crypto);
        let mut buf = vec![0u8; 2048];
        let (len, _) = tokio::time::timeout(TO, pbx_rtp_sdp.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        let plain = srtp_rx
            .unprotect(&buf[..len])
            .expect("client SRTP packet must verify & decrypt cleanly");
        let rtp_pkt = RtpPacket::parse(Bytes::from(plain)).unwrap();
        assert_eq!(rtp_pkt.payload_type, 8);
        assert_eq!(rtp_pkt.payload.len(), 160);

        // 4. Send an authenticated SRTP packet from an ALTERNATE UDP port -> Symmetric RTP must switch!
        let mut srtp_tx = SrtpContext::from_crypto(&peer_crypto);
        let peer_pkt = RtpPacket::new(8, 1, 160, 0x1122_3344, Bytes::from(vec![0xD5u8; 160]));
        let enc = srtp_tx.protect(&peer_pkt.serialize()).unwrap();
        pbx_rtp_alt.send_to(&enc, client_rtp_addr).await.unwrap();

        // Client's next SRTP packet should now arrive at pbx_rtp_alt!
        let (alt_len, _) = tokio::time::timeout(TO, pbx_rtp_alt.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        let alt_plain = srtp_rx
            .unprotect(&buf[..alt_len])
            .expect("symmetric SRTP packet must verify & decrypt cleanly");
        assert_eq!(RtpPacket::parse(Bytes::from(alt_plain)).unwrap().payload_type, 8);

        // 5. Hold re-INVITE must preserve RTP/SAVP + a=crypto: + a=sendonly!
        let hold_inv = stream_read_sip(&mut tls, &mut framer).await;
        assert_eq!(hold_inv.method(), Some("INVITE"));
        let hold_sdp = String::from_utf8_lossy(&hold_inv.body);
        assert!(hold_sdp.contains("RTP/SAVP"), "Hold re-INVITE must keep SRTP: {hold_sdp}");
        assert!(hold_sdp.contains("a=crypto:"), "Hold re-INVITE must keep a=crypto: {hold_sdp}");
        assert!(hold_sdp.contains("a=sendonly"), "{hold_sdp}");
        let mut hold_ok = reply(&hold_inv, 200, "OK", Some("tlssrtp1"));
        hold_ok.set_header("Content-Type", "application/sdp");
        hold_ok.body = format!(
            "v=0\r\no=TlsPbx 1 2 IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\n\
             m=audio {pbx_rtp_sdp_port} RTP/SAVP 8\r\na=rtpmap:8 PCMA/8000\r\n{}\r\na=recvonly\r\n",
            peer_crypto.to_sdp_line()
        )
        .into_bytes();
        tls.write_all(&hold_ok.serialize()).await.unwrap();
        let _hold_ack = stream_read_sip(&mut tls, &mut framer).await;

        let bye = stream_read_sip(&mut tls, &mut framer).await;
        assert_eq!(bye.method(), Some("BYE"));
        tls.write_all(&reply(&bye, 200, "OK", Some("tlssrtp1")).serialize()).await.unwrap();
    });

    let cfg = SipConfig {
        server_ip: "127.0.0.1".into(),
        server_port: pbx_port,
        username: "alice".into(),
        password: "secret".into(),
        realm: "localhost".into(),
        local_ip: "127.0.0.1".into(),
        local_port: 0,
        transport: SipTransportKind::Tls,
        srtp: SrtpMode::Optional,
        tls_allow_invalid_certs: true,
        ..Default::default()
    };
    let (client, _events) = SipClient::new(cfg).await.unwrap();
    let mut call = client.dial_with_call_id("cid-tls-srtp", "300").await.expect("TLS+SRTP dial failed");
    assert!(call.is_encrypted(), "call must report SRTP active");

    // Wait briefly for Symmetric RTP exchange before holding
    tokio::time::sleep(Duration::from_millis(120)).await;
    client.hold(&mut call).await.expect("SRTP hold failed");
    client.hangup(&call).await.unwrap();
    server_task.await.unwrap();
}

#[tokio::test]
async fn tls_optional_srtp_falls_back_to_plain_rtp_on_488() {
    use super::transport::{SipStreamFramer, SipTransportKind};
    use crate::rtp::SrtpMode;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = listener.local_addr().unwrap().port();
    let pbx_rtp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_rtp_port = pbx_rtp.local_addr().unwrap().port();
    let acceptor = build_test_tls_acceptor();

    let server_task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let mut framer = SipStreamFramer::new();

        // 1. First INVITE offers RTP/SAVP -> server rejects with 488
        let inv1 = stream_read_sip(&mut tls, &mut framer).await;
        assert_eq!(inv1.method(), Some("INVITE"));
        assert!(String::from_utf8_lossy(&inv1.body).contains("RTP/SAVP"));
        tls.write_all(&reply(&inv1, 488, "Not Acceptable Here", Some("fb1")).serialize())
            .await
            .unwrap();
        let ack1 = stream_read_sip(&mut tls, &mut framer).await;
        assert_eq!(ack1.method(), Some("ACK"));

        // 2. Automatic fallback INVITE offers plain RTP/AVP without a=crypto:
        let inv2 = stream_read_sip(&mut tls, &mut framer).await;
        assert_eq!(inv2.method(), Some("INVITE"));
        let sdp2 = String::from_utf8_lossy(&inv2.body);
        assert!(sdp2.contains("RTP/AVP"), "{sdp2}");
        assert!(!sdp2.contains("a=crypto:"), "{sdp2}");
        let mut ok = reply(&inv2, 200, "OK", Some("fb2"));
        ok.set_header("Contact", &format!("<sip:301@127.0.0.1:{pbx_port};transport=tls>"));
        ok.set_header("Content-Type", "application/sdp");
        ok.body = pbx_sdp(pbx_rtp_port);
        tls.write_all(&ok.serialize()).await.unwrap();

        let _ack2 = stream_read_sip(&mut tls, &mut framer).await;
        let bye = stream_read_sip(&mut tls, &mut framer).await;
        tls.write_all(&reply(&bye, 200, "OK", Some("fb2")).serialize()).await.unwrap();
    });

    let cfg = SipConfig {
        server_ip: "127.0.0.1".into(),
        server_port: pbx_port,
        username: "alice".into(),
        password: "secret".into(),
        realm: "localhost".into(),
        local_ip: "127.0.0.1".into(),
        local_port: 0,
        transport: SipTransportKind::Tls,
        srtp: SrtpMode::Optional,
        tls_allow_invalid_certs: true,
        ..Default::default()
    };
    let (client, _events) = SipClient::new(cfg).await.unwrap();
    let call = client
        .dial_with_call_id("cid-srtp-fallback", "301")
        .await
        .expect("fallback dial must succeed");
    assert!(!call.is_encrypted(), "fallback call must use plain RTP");
    client.hangup(&call).await.unwrap();
    server_task.await.unwrap();
}

#[tokio::test]
async fn udp_nat_via_rport_received_updates_advertised_contact() {
    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = pbx.local_addr().unwrap().port();
    let (client, _events) = SipClient::new(config(pbx_port, free_udp_port())).await.unwrap();
    let client = Arc::new(client);

    let c_reg = client.clone();
    let reg_task = tokio::spawn(async move { c_reg.register(3600).await });

    let (reg, src) = recv_request(&pbx, "REGISTER").await;
    let orig_via = reg.get_header("Via").unwrap().to_string();
    let nat_via = orig_via.replace(";rport", ";received=198.51.100.77;rport=61234");
    let mut ok = reply(&reg, 200, "OK", Some("nat1"));
    ok.set_header("Via", &nat_via);
    pbx.send_to(&ok.serialize(), src).await.unwrap();

    tokio::time::timeout(TO, reg_task).await.unwrap().unwrap().unwrap();
    assert_eq!(
        client.advertised_addr(),
        "198.51.100.77:61234".parse().unwrap(),
        "Via received/rport must update advertised NAT address"
    );
}

#[tokio::test]
async fn ipv6_loopback_register_and_outbound_call() {
    let Ok(pbx) = UdpSocket::bind("[::1]:0").await else {
        // Skip gracefully if the host kernel has IPv6 disabled
        return;
    };
    let pbx_port = pbx.local_addr().unwrap().port();
    let pbx_rtp = UdpSocket::bind("[::1]:0").await.unwrap();
    let pbx_rtp_port = pbx_rtp.local_addr().unwrap().port();

    let cfg = SipConfig {
        server_ip: "::1".into(),
        server_port: pbx_port,
        username: "v6user".into(),
        password: "secret".into(),
        realm: "::1".into(),
        local_ip: "::1".into(),
        local_port: 0,
        swyx_compat: false,
        ..Default::default()
    };
    let (client, _events) = SipClient::new(cfg).await.unwrap();
    let client = Arc::new(client);

    let c_reg = client.clone();
    let reg_task = tokio::spawn(async move { c_reg.register(3600).await });
    let (reg, src) = recv_request(&pbx, "REGISTER").await;
    assert!(reg.get_header("Via").unwrap().contains("[::1]:"), "{:?}", reg.get_header("Via"));
    assert!(reg.get_header("Contact").unwrap().contains("@[::1]:"), "{:?}", reg.get_header("Contact"));
    pbx.send_to(&reply(&reg, 200, "OK", Some("v6reg")).serialize(), src).await.unwrap();
    tokio::time::timeout(TO, reg_task).await.unwrap().unwrap().unwrap();

    let c_dial = client.clone();
    let dial_task = tokio::spawn(async move { c_dial.dial_with_call_id("cid-v6-1", "400").await });
    let (inv, inv_src) = recv_request(&pbx, "INVITE").await;
    let offer_sdp = String::from_utf8_lossy(&inv.body);
    assert!(offer_sdp.contains("IN IP6 ::1"), "{offer_sdp}");

    let mut ok = reply(&inv, 200, "OK", Some("v6call"));
    ok.set_header("Contact", &format!("<sip:400@[::1]:{pbx_port}>"));
    ok.set_header("Content-Type", "application/sdp");
    ok.body = format!(
        "v=0\r\no=- 1 1 IN IP6 ::1\r\ns=-\r\nc=IN IP6 ::1\r\nt=0 0\r\n\
         m=audio {pbx_rtp_port} RTP/AVP 8 101\r\na=rtpmap:8 PCMA/8000\r\na=rtpmap:101 telephone-event/8000\r\na=sendrecv\r\n"
    )
    .into_bytes();
    pbx.send_to(&ok.serialize(), inv_src).await.unwrap();
    let _ack = recv_request(&pbx, "ACK").await;

    let call = tokio::time::timeout(TO, dial_task).await.unwrap().unwrap().expect("IPv6 dial failed");
    let mut buf = vec![0u8; 2048];
    let (len, _) = tokio::time::timeout(TO, pbx_rtp.recv_from(&mut buf)).await.unwrap().unwrap();
    assert_eq!(RtpPacket::parse(Bytes::copy_from_slice(&buf[..len])).unwrap().payload_type, 8);

    let hc = client.clone();
    let hang = tokio::spawn(async move { hc.hangup(&call).await });
    let (bye, bsrc) = recv_request(&pbx, "BYE").await;
    pbx.send_to(&reply(&bye, 200, "OK", Some("v6call")).serialize(), bsrc).await.unwrap();
    tokio::time::timeout(TO, hang).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn rfc4235_blf_subscribe_notify_and_unsubscribe() {
    use super::blf::BlfState;

    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = pbx.local_addr().unwrap().port();
    let client_port = free_udp_port();
    let mut cfg = config(pbx_port, client_port);
    cfg.swyx_compat = false;
    cfg.username = "1001".into();
    let (client, mut events) = SipClient::new(cfg).await.unwrap();
    let client = Arc::new(client);

    // 1. Sync BLF targets -> SUBSCRIBE Event: dialog with 401 challenge + 200 OK
    let c_sub = client.clone();
    let sub_task = tokio::spawn(async move {
        c_sub.sync_blf_targets(&["1002".to_string()]).await;
    });

    let (sub1, src1) = recv_request(&pbx, "SUBSCRIBE").await;
    assert_eq!(sub1.get_header("Event"), Some("dialog"));
    assert_eq!(sub1.get_header("Accept"), Some("application/dialog-info+xml"));
    let mut ch = reply(&sub1, 401, "Unauthorized", Some("blfch"));
    ch.set_header(
        "WWW-Authenticate",
        "Digest realm=\"127.0.0.1\", nonce=\"blfnonce\", qop=\"auth\"",
    );
    pbx.send_to(&ch.serialize(), src1).await.unwrap();

    let (sub2, src2) = recv_request(&pbx, "SUBSCRIBE").await;
    assert!(sub2.get_header("Authorization").is_some());
    let mut sub_ok = reply(&sub2, 200, "OK", Some("blftag1"));
    sub_ok.set_header("Expires", "600");
    pbx.send_to(&sub_ok.serialize(), src2).await.unwrap();
    tokio::time::timeout(TO, sub_task).await.unwrap().unwrap();

    // 2. PBX pushes NOTIFY (early/ringing -> confirmed/busy -> terminated/available)
    let client_addr: std::net::SocketAddr = format!("127.0.0.1:{client_port}").parse().unwrap();
    let send_notify = |cseq: u32, body: &str| {
        let mut n = SipMessage::new_request("NOTIFY", &format!("sip:1001@127.0.0.1:{client_port}"));
        n.set_header("Via", &format!("SIP/2.0/UDP 127.0.0.1:{pbx_port};branch=z9hG4bKblf{cseq}"));
        n.set_header("From", "<sip:1002@127.0.0.1>;tag=blftag1");
        n.set_header("To", "<sip:1001@127.0.0.1>;tag=local");
        n.set_header("Call-ID", sub2.get_header("Call-ID").unwrap());
        n.set_header("CSeq", &format!("{cseq} NOTIFY"));
        n.set_header("Event", "dialog");
        n.set_header("Subscription-State", "active;expires=599");
        n.set_header("Content-Type", "application/dialog-info+xml");
        n.body = body.as_bytes().to_vec();
        n.serialize()
    };

    let xml_ringing = r#"<?xml version="1.0"?>
<dialog-info xmlns="urn:ietf:params:xml:ns:dialog-info" version="1" state="full" entity="sip:1002@127.0.0.1">
  <dialog id="d1" direction="recipient"><state>early</state><remote><identity display="Clara">sip:201@127.0.0.1</identity></remote></dialog>
</dialog-info>"#;
    pbx.send_to(&send_notify(1, xml_ringing), client_addr).await.unwrap();
    let (ok1, _) = recv_msg(&pbx).await;
    assert_eq!(ok1.status_code(), Some(200));
    let ev1 = tokio::time::timeout(TO, events.recv()).await.unwrap().unwrap();
    assert!(matches!(
        ev1,
        SipEvent::BlfStateChanged { ref target, state: BlfState::Ringing, ref remote_caller }
        if target == "1002" && remote_caller.as_deref() == Some("Clara")
    ), "{ev1:?}");

    let xml_busy = r#"<dialog-info xmlns="urn:ietf:params:xml:ns:dialog-info" version="2" state="full" entity="sip:1002@127.0.0.1">
  <dialog id="d1" direction="recipient"><state>confirmed</state></dialog>
</dialog-info>"#;
    pbx.send_to(&send_notify(2, xml_busy), client_addr).await.unwrap();
    let (ok2, _) = recv_msg(&pbx).await;
    assert_eq!(ok2.status_code(), Some(200));
    let ev2 = tokio::time::timeout(TO, events.recv()).await.unwrap().unwrap();
    assert!(matches!(
        ev2,
        SipEvent::BlfStateChanged { ref target, state: BlfState::Busy, .. } if target == "1002"
    ), "{ev2:?}");

    let xml_idle = r#"<dialog-info xmlns="urn:ietf:params:xml:ns:dialog-info" version="3" state="full" entity="sip:1002@127.0.0.1">
  <dialog id="d1"><state>terminated</state></dialog>
</dialog-info>"#;
    pbx.send_to(&send_notify(3, xml_idle), client_addr).await.unwrap();
    let (ok3, _) = recv_msg(&pbx).await;
    assert_eq!(ok3.status_code(), Some(200));
    let ev3 = tokio::time::timeout(TO, events.recv()).await.unwrap().unwrap();
    assert!(matches!(
        ev3,
        SipEvent::BlfStateChanged { ref target, state: BlfState::Available, .. } if target == "1002"
    ), "{ev3:?}");

    // 3. Removing the target unsubscribes cleanly with Expires: 0
    let c_unsub = client.clone();
    let unsub_task = tokio::spawn(async move {
        c_unsub.sync_blf_targets(&[]).await;
    });
    let (unsub, usrc) = recv_request(&pbx, "SUBSCRIBE").await;
    assert_eq!(unsub.get_header("Expires"), Some("0"));
    pbx.send_to(&reply(&unsub, 200, "OK", Some("blftag1")).serialize(), usrc).await.unwrap();
    tokio::time::timeout(TO, unsub_task).await.unwrap().unwrap();
}

#[tokio::test]
async fn rfc4235_blf_gracefully_backs_off_on_489_bad_event() {
    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = pbx.local_addr().unwrap().port();
    let mut cfg = config(pbx_port, free_udp_port());
    cfg.swyx_compat = false;
    cfg.username = "620".into();
    let (client, _events) = SipClient::new(cfg).await.unwrap();
    let client = Arc::new(client);

    let c_sub = client.clone();
    let sync_task = tokio::spawn(async move {
        c_sub
            .sync_blf_targets(&["621".into(), "622".into(), "623".into()])
            .await;
    });

    // Simulate FRITZ!Box / non-BLF server returning 489 Bad Event on the very first SUBSCRIBE
    let (sub1, src1) = recv_request(&pbx, "SUBSCRIBE").await;
    pbx.send_to(&reply(&sub1, 489, "Bad Event", Some("nobfl")).serialize(), src1)
        .await
        .unwrap();

    tokio::time::timeout(TO, sync_task).await.unwrap().unwrap();

    // Must NOT spam 622 or 623 after 489 Bad Event
    let mut buf = [0u8; 2048];
    assert!(
        tokio::time::timeout(Duration::from_millis(250), pbx.recv_from(&mut buf))
            .await
            .is_err(),
        "must stop sending BLF SUBSCRIBEs after 489 Bad Event"
    );
}

#[tokio::test]
async fn incoming_cancel_with_multiple_reason_headers_detects_answered_elsewhere() {
    let client_port = free_udp_port();
    let (_client, mut events) = SipClient::new(config(5060, client_port)).await.unwrap();
    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target: std::net::SocketAddr = format!("127.0.0.1:{client_port}").parse().unwrap();

    let inv = incoming_invite("cid-in-cancel-multi-reason", client_port, 40000);
    pbx.send_to(&inv.serialize(), target).await.unwrap();
    let _ = recv_msg(&pbx).await;
    let _ = events.recv().await;

    let raw_cancel = format!(
        "CANCEL sip:x@127.0.0.1 SIP/2.0\r\n\
         Via: {}\r\n\
         From: {}\r\n\
         To: {}\r\n\
         Call-ID: cid-in-cancel-multi-reason\r\n\
         CSeq: 7 CANCEL\r\n\
         Reason: Q.850;cause=16;text=\"Normal call clearing\"\r\n\
         Reason: SIP;cause=200;text=\"Call completed elsewhere\"\r\n\
         Content-Length: 0\r\n\r\n",
        inv.get_header("Via").unwrap(),
        inv.get_header("From").unwrap(),
        inv.get_header("To").unwrap(),
    );
    let parsed = SipMessage::parse(raw_cancel.as_bytes()).unwrap();
    assert_eq!(
        parsed.get_header("Reason"),
        Some("Q.850;cause=16;text=\"Normal call clearing\", SIP;cause=200;text=\"Call completed elsewhere\"")
    );

    pbx.send_to(raw_cancel.as_bytes(), target).await.unwrap();
    for _ in 0..2 {
        let _ = recv_msg(&pbx).await;
    }
    let ev = tokio::time::timeout(TO, events.recv()).await.unwrap().unwrap();
    assert!(
        matches!(ev, SipEvent::CallEnded { ref reason, .. } if reason == "Answered elsewhere"),
        "{ev:?}"
    );
}

#[tokio::test]
async fn incoming_cancel_with_q850_cause_26_detects_answered_elsewhere() {
    let client_port = free_udp_port();
    let (_client, mut events) = SipClient::new(config(5060, client_port)).await.unwrap();
    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target: std::net::SocketAddr = format!("127.0.0.1:{client_port}").parse().unwrap();

    let inv = incoming_invite("cid-in-cancel-q850-26", client_port, 40000);
    pbx.send_to(&inv.serialize(), target).await.unwrap();
    let _ = recv_msg(&pbx).await;
    let _ = events.recv().await;

    let mut cancel = SipMessage::new_request("CANCEL", "sip:x@127.0.0.1");
    cancel.set_header("Via", inv.get_header("Via").unwrap());
    cancel.set_header("From", inv.get_header("From").unwrap());
    cancel.set_header("To", inv.get_header("To").unwrap());
    cancel.set_header("Call-ID", "cid-in-cancel-q850-26");
    cancel.set_header("CSeq", "7 CANCEL");
    cancel.set_header("Reason", "Q.850;cause=26;text=\"Non-selected user clearing\"");
    pbx.send_to(&cancel.serialize(), target).await.unwrap();

    for _ in 0..2 {
        let _ = recv_msg(&pbx).await;
    }
    let ev = tokio::time::timeout(TO, events.recv()).await.unwrap().unwrap();
    assert!(
        matches!(ev, SipEvent::CallEnded { ref reason, .. } if reason == "Answered elsewhere"),
        "{ev:?}"
    );
}

#[tokio::test]
async fn incoming_cancel_without_elsewhere_reason_reports_caller_cancelled() {
    use super::client::is_answered_elsewhere_reason;

    assert!(!is_answered_elsewhere_reason(""));
    assert!(!is_answered_elsewhere_reason(
        "Q.850;cause=16;text=\"Normal call clearing\""
    ));
    assert!(is_answered_elsewhere_reason(
        "SIP ; cause = 200 ; text=\"Call completed elsewhere\""
    ));
    assert!(is_answered_elsewhere_reason("Q.850; cause=26"));

    let client_port = free_udp_port();
    let (_client, mut events) = SipClient::new(config(5060, client_port)).await.unwrap();
    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target: std::net::SocketAddr = format!("127.0.0.1:{client_port}").parse().unwrap();

    let inv = incoming_invite("cid-in-cancel-plain", client_port, 40000);
    pbx.send_to(&inv.serialize(), target).await.unwrap();
    let _ = recv_msg(&pbx).await;
    let _ = events.recv().await;

    let mut cancel = SipMessage::new_request("CANCEL", "sip:x@127.0.0.1");
    cancel.set_header("Via", inv.get_header("Via").unwrap());
    cancel.set_header("From", inv.get_header("From").unwrap());
    cancel.set_header("To", inv.get_header("To").unwrap());
    cancel.set_header("Call-ID", "cid-in-cancel-plain");
    cancel.set_header("CSeq", "7 CANCEL");
    pbx.send_to(&cancel.serialize(), target).await.unwrap();

    for _ in 0..2 {
        let _ = recv_msg(&pbx).await;
    }
    let ev = tokio::time::timeout(TO, events.recv()).await.unwrap().unwrap();
    assert!(
        matches!(ev, SipEvent::CallEnded { ref reason, .. } if reason == "Caller cancelled call"),
        "{ev:?}"
    );
}

#[tokio::test]
async fn outbound_call_pre_cancelled_before_dial_sends_no_invite() {
    let pbx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let pbx_port = pbx.local_addr().unwrap().port();
    let client_port = free_udp_port();
    let (client, _events) = SipClient::new(config(pbx_port, client_port)).await.unwrap();

    // User clicks Hangup before `dial_with_call_id` has even started / bound RTP
    assert!(!client.cancel_outgoing("cid-pre-cancel-1").await);

    let err = client
        .dial_with_call_id("cid-pre-cancel-1", "839")
        .await
        .expect_err("pre-cancelled dial must abort before sending INVITE");
    assert!(err.to_string().contains("canceled"), "{err}");

    // Verify no INVITE ever reached the PBX socket
    let mut buf = [0u8; 512];
    let recv = tokio::time::timeout(Duration::from_millis(120), pbx.recv_from(&mut buf)).await;
    assert!(recv.is_err(), "no SIP INVITE should be transmitted for a pre-cancelled call");
}
