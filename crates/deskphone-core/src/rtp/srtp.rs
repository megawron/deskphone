//! Pure-Rust SDES-SRTP implementation per RFC 3711 (SRTP) and RFC 4568 (SDP Security Descriptions).
//!
//! Supports the two universal SIP telephony crypto suites:
//! - `AES_CM_128_HMAC_SHA1_80` (10-byte authentication tag, default)
//! - `AES_CM_128_HMAC_SHA1_32` (4-byte authentication tag)
//!
//! Uses hardware-accelerated `aes::Aes128` (`AES-NI` / `ARMv8` when available) for AES-128-CM
//! key derivation and payload encryption, and `ring::hmac` for constant-time HMAC-SHA1.

use aes::cipher::{BlockCipherEncrypt, KeyInit};
use aes::{Aes128, Block};
use anyhow::{anyhow, Result};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use rand::RngCore;
use ring::hmac;

/// Media encryption policy for SIP calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SrtpMode {
    /// Never offer or accept SRTP (`RTP/AVP` only).
    Disabled,
    /// Automatic / opportunistic: offers SDES-SRTP (`RTP/SAVP`) over TLS (with automatic
    /// `488` fallback to plain `RTP/AVP`), and accepts incoming SRTP calls on any transport.
    #[default]
    Optional,
    /// Require SDES-SRTP (`RTP/SAVP`) for all outgoing and incoming calls.
    Required,
}

/// Supported RFC 4568 / RFC 3711 SDES-SRTP crypto suites.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SrtpSuite {
    AesCm128HmacSha1_80,
    AesCm128HmacSha1_32,
}

impl SrtpSuite {
    pub fn sdp_name(&self) -> &'static str {
        match self {
            SrtpSuite::AesCm128HmacSha1_80 => "AES_CM_128_HMAC_SHA1_80",
            SrtpSuite::AesCm128HmacSha1_32 => "AES_CM_128_HMAC_SHA1_32",
        }
    }

    pub fn from_sdp_name(name: &str) -> Option<Self> {
        match name.trim() {
            "AES_CM_128_HMAC_SHA1_80" => Some(SrtpSuite::AesCm128HmacSha1_80),
            "AES_CM_128_HMAC_SHA1_32" => Some(SrtpSuite::AesCm128HmacSha1_32),
            _ => None,
        }
    }

    pub fn auth_tag_len(&self) -> usize {
        match self {
            SrtpSuite::AesCm128HmacSha1_80 => 10,
            SrtpSuite::AesCm128HmacSha1_32 => 4,
        }
    }
}

/// Parsed or generated RFC 4568 `a=crypto:<tag> <suite> inline:<base64>` attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdesCryptoAttribute {
    pub tag: u32,
    pub suite: SrtpSuite,
    pub master_key: [u8; 16],
    pub master_salt: [u8; 14],
}

impl SdesCryptoAttribute {
    /// Generates a fresh cryptographically random master key (128-bit) and salt (112-bit).
    pub fn generate(tag: u32, suite: SrtpSuite) -> Self {
        let mut master_key = [0u8; 16];
        let mut master_salt = [0u8; 14];
        let mut rng = rand::rngs::OsRng;
        rng.fill_bytes(&mut master_key);
        rng.fill_bytes(&mut master_salt);
        Self {
            tag,
            suite,
            master_key,
            master_salt,
        }
    }

    /// Generates our standard pair of offered SDES suites (`80`-bit preferred, `32`-bit fallback).
    pub fn generate_default_offers() -> Vec<Self> {
        vec![
            Self::generate(1, SrtpSuite::AesCm128HmacSha1_80),
            Self::generate(2, SrtpSuite::AesCm128HmacSha1_32),
        ]
    }

    /// Formats as an SDP attribute line without trailing `\r\n`
    /// (e.g. `a=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:...`).
    pub fn to_sdp_line(&self) -> String {
        let mut raw = [0u8; 30];
        raw[..16].copy_from_slice(&self.master_key);
        raw[16..30].copy_from_slice(&self.master_salt);
        let encoded = BASE64.encode(raw);
        format!("a=crypto:{} {} inline:{}", self.tag, self.suite.sdp_name(), encoded)
    }

    /// Parses the value after `a=crypto:` (e.g. `"1 AES_CM_128_HMAC_SHA1_80 inline:..."`).
    pub fn parse_value(val: &str) -> Option<Self> {
        let mut parts = val.split_whitespace();
        let tag = parts.next()?.parse::<u32>().ok()?;
        let suite = SrtpSuite::from_sdp_name(parts.next()?)?;
        let key_param = parts.next()?;
        let inline_rest = key_param.strip_prefix("inline:")?;
        // Strip optional `|lifetime|mki` parameters per RFC 4568 §6.1
        let b64 = inline_rest.split('|').next()?.trim();
        let decoded = BASE64.decode(b64).ok()?;
        if decoded.len() != 30 {
            return None;
        }
        let mut master_key = [0u8; 16];
        let mut master_salt = [0u8; 14];
        master_key.copy_from_slice(&decoded[..16]);
        master_salt.copy_from_slice(&decoded[16..30]);
        Some(Self {
            tag,
            suite,
            master_key,
            master_salt,
        })
    }
}

/// Stateful per-direction SRTP cryptographic context (RFC 3711).
///
/// One `SrtpContext` is used for outbound encryption (`protect`) and a separate
/// `SrtpContext` (with the peer's SDES key/salt) for inbound decryption (`unprotect`).
#[derive(Clone)]
pub struct SrtpContext {
    suite: SrtpSuite,
    enc_cipher: Aes128,
    auth_key: hmac::Key,
    session_salt: [u8; 14],
    /// Current 32-bit Rollover Counter (ROC)
    roc: u32,
    /// Highest seen 16-bit RTP sequence number (`s_l`)
    s_l: u16,
    initialized: bool,
    /// 64-packet anti-replay window bitmask (bit 0 = highest seen index)
    replay_window: u64,
}

impl std::fmt::Debug for SrtpContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SrtpContext")
            .field("suite", &self.suite)
            .field("roc", &self.roc)
            .field("initialized", &self.initialized)
            .finish()
    }
}

impl SrtpContext {
    /// Creates an SRTP context by deriving session keys `(k_e, k_a, k_s)` from the
    /// SDES master key and master salt per RFC 3711 §4.3.1 (`key_derivation_rate = 0`).
    pub fn from_crypto(attr: &SdesCryptoAttribute) -> Self {
        Self::new(attr.suite, attr.master_key, attr.master_salt)
    }

    pub fn new(suite: SrtpSuite, master_key: [u8; 16], master_salt: [u8; 14]) -> Self {
        let (k_e, k_a, k_s) = derive_session_keys(&master_key, &master_salt);
        let enc_cipher = Aes128::new_from_slice(&k_e).expect("16-byte AES-128 key");
        let auth_key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &k_a);
        Self {
            suite,
            enc_cipher,
            auth_key,
            session_salt: k_s,
            roc: 0,
            s_l: 0,
            initialized: false,
            replay_window: 0,
        }
    }

    pub fn suite(&self) -> SrtpSuite {
        self.suite
    }

    /// Encrypts and authenticates an outgoing plain RTP packet into an SRTP packet.
    pub fn protect(&mut self, rtp_packet: &[u8]) -> Result<Vec<u8>> {
        let (hdr_len, seq, ssrc) = parse_rtp_header_meta(rtp_packet)?;
        if !self.initialized {
            self.s_l = seq;
            self.roc = 0;
            self.initialized = true;
        } else {
            let (roc_est, _) = estimate_index(self.roc, self.s_l, seq);
            if roc_est > self.roc {
                self.roc = roc_est;
                self.s_l = seq;
            } else if roc_est == self.roc && seq > self.s_l {
                self.s_l = seq;
            }
        }

        let roc = self.roc;
        let tag_len = self.suite.auth_tag_len();
        let mut out = Vec::with_capacity(rtp_packet.len() + tag_len);
        out.extend_from_slice(rtp_packet);

        // Encrypt RTP payload in place using AES-128-CM (RFC 3711 §4.1.1)
        let pkt_index = ((roc as u64) << 16) | (seq as u64);
        aes_cm_xor(&self.enc_cipher, &self.session_salt, ssrc, pkt_index, &mut out[hdr_len..]);

        // Authenticate header || encrypted_payload || ROC (RFC 3711 §4.2.1)
        let tag = compute_auth_tag(&self.auth_key, &out, roc);
        out.extend_from_slice(&tag[..tag_len]);
        Ok(out)
    }

    /// Authenticates, replay-checks, and decrypts an incoming SRTP packet into a plain RTP packet.
    pub fn unprotect(&mut self, srtp_packet: &[u8]) -> Result<Vec<u8>> {
        let tag_len = self.suite.auth_tag_len();
        if srtp_packet.len() < 12 + tag_len {
            return Err(anyhow!("SRTP packet too short ({} bytes)", srtp_packet.len()));
        }
        let auth_end = srtp_packet.len() - tag_len;
        let (hdr_len, seq, ssrc) = parse_rtp_header_meta(&srtp_packet[..auth_end])?;
        if hdr_len > auth_end {
            return Err(anyhow!("SRTP header exceeds authenticated payload"));
        }

        let (roc_est, pkt_index) = if !self.initialized {
            (0u32, seq as u64)
        } else {
            estimate_index(self.roc, self.s_l, seq)
        };

        // Anti-replay check (64-packet sliding window) before crypto work
        if self.initialized {
            let highest = ((self.roc as u64) << 16) | (self.s_l as u64);
            if pkt_index <= highest {
                let delta = highest - pkt_index;
                if delta >= 64 {
                    return Err(anyhow!("SRTP packet too old (replay window exceeded)"));
                }
                if (self.replay_window & (1u64 << delta)) != 0 {
                    return Err(anyhow!("SRTP duplicate/replayed packet rejected"));
                }
            }
        }

        // Verify HMAC-SHA1 tag in constant time
        let expected_tag = compute_auth_tag(&self.auth_key, &srtp_packet[..auth_end], roc_est);
        let received_tag = &srtp_packet[auth_end..];
        if !constant_time_eq(&expected_tag[..tag_len], received_tag) {
            return Err(anyhow!("SRTP authentication tag verification failed"));
        }

        // Update ROC / s_l and anti-replay window ONLY after authentication succeeds
        if !self.initialized {
            self.roc = roc_est;
            self.s_l = seq;
            self.replay_window = 1;
            self.initialized = true;
        } else {
            let highest = ((self.roc as u64) << 16) | (self.s_l as u64);
            if pkt_index > highest {
                let shift = pkt_index - highest;
                if shift >= 64 {
                    self.replay_window = 1;
                } else {
                    self.replay_window = (self.replay_window << shift) | 1;
                }
                self.roc = roc_est;
                self.s_l = seq;
            } else {
                let delta = highest - pkt_index;
                self.replay_window |= 1u64 << delta;
            }
        }

        // Decrypt RTP payload
        let mut plain = srtp_packet[..auth_end].to_vec();
        aes_cm_xor(&self.enc_cipher, &self.session_salt, ssrc, pkt_index, &mut plain[hdr_len..]);
        Ok(plain)
    }
}

/// Derives `(k_e: 16B, k_a: 20B, k_s: 14B)` per RFC 3711 §4.3.1 (`key_derivation_rate = 0`).
pub(crate) fn derive_session_keys(
    master_key: &[u8; 16],
    master_salt: &[u8; 14],
) -> ([u8; 16], [u8; 20], [u8; 14]) {
    let cipher = Aes128::new_from_slice(master_key).expect("16-byte AES-128 key");

    let mut k_e = [0u8; 16];
    let mut k_a = [0u8; 20];
    let mut k_s = [0u8; 14];

    prf_derive(&cipher, master_salt, 0x00, &mut k_e);
    prf_derive(&cipher, master_salt, 0x01, &mut k_a);
    prf_derive(&cipher, master_salt, 0x02, &mut k_s);

    (k_e, k_a, k_s)
}

/// RFC 3711 §4.3.1 AES-CM PRF key derivation with `r = 0` (`key_derivation_rate = 0`).
fn prf_derive(cipher: &Aes128, master_salt: &[u8; 14], label: u8, out: &mut [u8]) {
    // key_id = label (8 bits) || r (48 bits = 0) -> 7 bytes right-aligned against 14-byte salt:
    // byte 7 of salt is XORed with `label`.
    let mut base_iv = [0u8; 16];
    base_iv[..14].copy_from_slice(master_salt);
    base_iv[7] ^= label;

    let mut ctr: u16 = 0;
    for chunk in out.chunks_mut(16) {
        let mut iv = base_iv;
        iv[14..16].copy_from_slice(&ctr.to_be_bytes());
        let mut block = Block::from(iv);
        cipher.encrypt_block(&mut block);
        chunk.copy_from_slice(&block[..chunk.len()]);
        ctr = ctr.wrapping_add(1);
    }
}

/// RFC 3711 §4.1.1 AES-128-CM payload encryption/decryption (XOR with keystream).
fn aes_cm_xor(
    cipher: &Aes128,
    session_salt: &[u8; 14],
    ssrc: u32,
    pkt_index: u64,
    data: &mut [u8],
) {
    // IV = (k_s * 2^16) XOR (SSRC * 2^64) XOR (i * 2^16)
    let mut base_iv = [0u8; 16];
    base_iv[..14].copy_from_slice(session_salt);

    let ssrc_be = ssrc.to_be_bytes();
    for i in 0..4 {
        base_iv[4 + i] ^= ssrc_be[i];
    }

    // 48-bit packet index occupies bytes 8..14
    let idx_be = pkt_index.to_be_bytes(); // 8 bytes; low 6 bytes are [2..8]
    for i in 0..6 {
        base_iv[8 + i] ^= idx_be[2 + i];
    }

    let mut ctr: u16 = 0;
    for chunk in data.chunks_mut(16) {
        let mut iv = base_iv;
        iv[14..16].copy_from_slice(&ctr.to_be_bytes());
        let mut block = Block::from(iv);
        cipher.encrypt_block(&mut block);
        for (dst, ks) in chunk.iter_mut().zip(block.iter()) {
            *dst ^= *ks;
        }
        ctr = ctr.wrapping_add(1);
    }
}

fn compute_auth_tag(auth_key: &hmac::Key, auth_portion: &[u8], roc: u32) -> [u8; 20] {
    let mut ctx = hmac::Context::with_key(auth_key);
    ctx.update(auth_portion);
    ctx.update(&roc.to_be_bytes());
    let sig = ctx.sign();
    let mut out = [0u8; 20];
    out.copy_from_slice(sig.as_ref());
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Parses RTP header byte length, sequence number, and SSRC (RFC 3550).
fn parse_rtp_header_meta(pkt: &[u8]) -> Result<(usize, u16, u32)> {
    if pkt.len() < 12 {
        return Err(anyhow!("RTP header too short"));
    }
    let b0 = pkt[0];
    if (b0 >> 6) != 2 {
        return Err(anyhow!("Not an RTP v2 packet"));
    }
    let cc = (b0 & 0x0F) as usize;
    let has_ext = (b0 & 0x10) != 0;
    let seq = u16::from_be_bytes([pkt[2], pkt[3]]);
    let ssrc = u32::from_be_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);

    let mut hdr_len = 12 + cc * 4;
    if hdr_len > pkt.len() {
        return Err(anyhow!("RTP CSRC list truncated"));
    }
    if has_ext {
        if hdr_len + 4 > pkt.len() {
            return Err(anyhow!("RTP extension header truncated"));
        }
        let ext_words = u16::from_be_bytes([pkt[hdr_len + 2], pkt[hdr_len + 3]]) as usize;
        hdr_len += 4 + ext_words * 4;
        if hdr_len > pkt.len() {
            return Err(anyhow!("RTP extension body truncated"));
        }
    }
    Ok((hdr_len, seq, ssrc))
}

/// RFC 3711 §3.3.1 Appendix A ROC estimation for incoming sequence number `seq`.
fn estimate_index(roc: u32, s_l: u16, seq: u16) -> (u32, u64) {
    let v = if s_l < 0x8000 {
        if seq > s_l && seq.wrapping_sub(s_l) > 0x8000 {
            roc.saturating_sub(1)
        } else {
            roc
        }
    } else if s_l.wrapping_sub(0x8000) > seq {
        roc.wrapping_add(1)
    } else {
        roc
    };
    let idx = ((v as u64) << 16) | (seq as u64);
    (v, idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtp::RtpPacket;
    use bytes::Bytes;

    fn hex_decode(s: &str) -> Vec<u8> {
        let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        (0..clean.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn rfc3711_appendix_b3_key_derivation_vector() {
        // Official RFC 3711 Appendix B.3 test vector
        let master_key: [u8; 16] = hex_decode("E1F97A0D3E018BE0D64FA32C06DE4139")
            .try_into()
            .unwrap();
        let master_salt: [u8; 14] = hex_decode("0EC675AD498AFEEBB6960B3AABE6")
            .try_into()
            .unwrap();

        let (k_e, k_a, k_s) = derive_session_keys(&master_key, &master_salt);

        assert_eq!(k_e.as_slice(), hex_decode("C61E7A93744F39EE10734AFE3FF7A087").as_slice());
        assert_eq!(k_s.as_slice(), hex_decode("30CBBC08863D8C85D49DB34A9AE1").as_slice());
        assert_eq!(
            k_a.as_slice(),
            hex_decode("CEBE321F6FF7716B6FD4AB49AF256A156D38BAA4").as_slice()
        );
    }

    #[test]
    fn sdes_crypto_attribute_roundtrip_and_parsing() {
        let attr = SdesCryptoAttribute::generate(1, SrtpSuite::AesCm128HmacSha1_80);
        let line = attr.to_sdp_line();
        assert!(line.starts_with("a=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:"));
        let parsed = SdesCryptoAttribute::parse_value(line.strip_prefix("a=crypto:").unwrap()).unwrap();
        assert_eq!(parsed, attr);

        // With optional RFC 4568 lifetime suffix
        let with_lifetime = format!("{}|2^31", line.strip_prefix("a=crypto:").unwrap());
        let parsed_lt = SdesCryptoAttribute::parse_value(&with_lifetime).unwrap();
        assert_eq!(parsed_lt, attr);
    }

    #[test]
    fn protect_unprotect_roundtrip_and_security_checks() {
        for suite in [SrtpSuite::AesCm128HmacSha1_80, SrtpSuite::AesCm128HmacSha1_32] {
            let attr = SdesCryptoAttribute::generate(1, suite);
            let mut tx = SrtpContext::from_crypto(&attr);
            let mut rx = SrtpContext::from_crypto(&attr);

            // Start right before 16-bit sequence rollover (65534 -> 65535 -> 0 -> 1)
            for (i, seq) in [65534u16, 65535, 0, 1, 2].into_iter().enumerate() {
                let payload = vec![0x5Au8.wrapping_add(i as u8); 160];
                let pkt = RtpPacket::new(8, seq, 1000 + (i as u32) * 160, 0xCAFE_BABE, Bytes::from(payload.clone()));
                let raw = pkt.serialize();

                let protected = tx.protect(&raw).unwrap();
                assert_eq!(protected.len(), raw.len() + suite.auth_tag_len());
                // Payload must actually be encrypted (ciphertext != plaintext)
                assert_ne!(&protected[12..12 + payload.len()], payload.as_slice());

                // Tampering with a single bit must fail authentication
                let mut tampered = protected.clone();
                tampered[20] ^= 0x01;
                assert!(rx.unprotect(&tampered).is_err());

                // Valid packet decrypts cleanly
                let plain = rx.unprotect(&protected).unwrap();
                assert_eq!(plain.as_slice(), raw.as_ref());

                // Replaying the exact same packet must be rejected
                assert!(rx.unprotect(&protected).is_err());
            }
            assert_eq!(tx.roc, 1, "sender ROC must increment across 65535 -> 0 rollover");
            assert_eq!(rx.roc, 1, "receiver ROC must increment across 65535 -> 0 rollover");
        }
    }
}
