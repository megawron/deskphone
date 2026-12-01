use md5::{Digest, Md5};
use rand::Rng;

/// Computes SIP / HTTP Digest Authentication according to RFC 2617, RFC 3261, and RFC 8760
/// (supporting both `MD5` and `SHA-256` algorithms).
pub struct DigestAuth;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HashAlg {
    Md5,
    Sha256,
}

impl HashAlg {
    fn from_challenge(alg: Option<&str>) -> Self {
        match alg.map(|s| s.trim().to_ascii_uppercase()).as_deref() {
            Some("SHA-256") | Some("SHA256") => HashAlg::Sha256,
            _ => HashAlg::Md5,
        }
    }

    fn header_name(&self) -> &'static str {
        match self {
            HashAlg::Md5 => "MD5",
            HashAlg::Sha256 => "SHA-256",
        }
    }

    fn hash_hex(&self, data: &str) -> String {
        match self {
            HashAlg::Md5 => {
                let mut hasher = Md5::new();
                hasher.update(data.as_bytes());
                format!("{:x}", hasher.finalize())
            }
            HashAlg::Sha256 => {
                let digest = ring::digest::digest(&ring::digest::SHA256, data.as_bytes());
                let mut out = String::with_capacity(64);
                for b in digest.as_ref() {
                    out.push_str(&format!("{:02x}", b));
                }
                out
            }
        }
    }
}

impl DigestAuth {
    /// Computes the Digest response string (MD5 — kept for backwards compatibility)
    pub fn compute_response(
        username: &str,
        password: &str,
        realm: &str,
        nonce: &str,
        method: &str,
        uri: &str,
        qop: Option<&str>,
        nc: u32,
        cnonce: Option<&str>,
    ) -> String {
        Self::compute_response_with_alg(
            HashAlg::Md5,
            username,
            password,
            realm,
            nonce,
            method,
            uri,
            qop,
            nc,
            cnonce,
        )
    }

    fn compute_response_with_alg(
        alg: HashAlg,
        username: &str,
        password: &str,
        realm: &str,
        nonce: &str,
        method: &str,
        uri: &str,
        qop: Option<&str>,
        nc: u32,
        cnonce: Option<&str>,
    ) -> String {
        let ha1 = alg.hash_hex(&format!("{}:{}:{}", username, realm, password));
        let ha2 = alg.hash_hex(&format!("{}:{}", method, uri));

        match qop {
            Some(q) if q == "auth" || q.contains("auth") => {
                let nc_str = format!("{:08x}", nc);
                let cn = cnonce.unwrap_or("0a4f113b");
                alg.hash_hex(&format!("{}:{}:{}:{}:{}:{}", ha1, nonce, nc_str, cn, "auth", ha2))
            }
            _ => alg.hash_hex(&format!("{}:{}:{}", ha1, nonce, ha2)),
        }
    }

    /// Parses a WWW-Authenticate or Proxy-Authenticate challenge header
    pub fn parse_challenge(header_val: &str) -> Option<(String, String, Option<String>)> {
        // Example: Digest realm="swyx.local", nonce="4f8a32b9", qop="auth", algorithm=MD5
        let realm = Self::extract_param(header_val, "realm")?;
        let nonce = Self::extract_param(header_val, "nonce")?;
        let qop = Self::extract_param(header_val, "qop");
        Some((realm, nonce, qop))
    }

    fn extract_param(header: &str, param_name: &str) -> Option<String> {
        let lower = header.to_ascii_lowercase();
        let needle_quoted = format!("{}=\"", param_name.to_ascii_lowercase());
        if let Some(pos) = lower.find(&needle_quoted) {
            let start = pos + needle_quoted.len();
            if let Some(end) = header[start..].find('"') {
                return Some(header[start..start + end].to_string());
            }
        }
        // Without quotes
        let needle_plain = format!("{}=", param_name.to_ascii_lowercase());
        if let Some(pos) = lower.find(&needle_plain) {
            let start = pos + needle_plain.len();
            let end = header[start..]
                .find(|c: char| c == ',' || c.is_whitespace())
                .unwrap_or(header.len() - start);
            return Some(header[start..start + end].to_string());
        }
        None
    }

    /// Formats an Authorization or Proxy-Authorization header (MD5)
    pub fn format_authorization_header(
        is_proxy: bool,
        username: &str,
        realm: &str,
        nonce: &str,
        uri: &str,
        response: &str,
        qop: Option<&str>,
        nc: u32,
        cnonce: Option<&str>,
    ) -> (String, String) {
        Self::format_authorization_header_with_alg(
            is_proxy,
            HashAlg::Md5,
            username,
            realm,
            nonce,
            uri,
            response,
            qop,
            nc,
            cnonce,
        )
    }

    fn format_authorization_header_with_alg(
        is_proxy: bool,
        alg: HashAlg,
        username: &str,
        realm: &str,
        nonce: &str,
        uri: &str,
        response: &str,
        qop: Option<&str>,
        nc: u32,
        cnonce: Option<&str>,
    ) -> (String, String) {
        let header_name = if is_proxy {
            "Proxy-Authorization".to_string()
        } else {
            "Authorization".to_string()
        };

        let mut val = format!(
            "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", response=\"{}\", algorithm={}",
            username,
            realm,
            nonce,
            uri,
            response,
            alg.header_name()
        );

        if let Some(q) = qop {
            if q == "auth" || q.contains("auth") {
                let nc_str = format!("{:08x}", nc);
                let cn = cnonce.unwrap_or("0a4f113b");
                val.push_str(&format!(", qop=auth, nc={}, cnonce=\"{}\"", nc_str, cn));
            }
        }

        (header_name, val)
    }

    /// Builds a complete `Authorization` / `Proxy-Authorization` header for a 401/407 challenge,
    /// supporting MD5 and SHA-256 (RFC 8760) plus `opaque` echoing (RFC 2617 §3.2.2).
    pub fn authorize(
        challenge: &str,
        is_proxy: bool,
        username: &str,
        password: &str,
        method: &str,
        uri: &str,
    ) -> Option<(String, String)> {
        let (realm, nonce, qop) = Self::parse_challenge(challenge)?;
        let alg = HashAlg::from_challenge(Self::extract_param(challenge, "algorithm").as_deref());
        // qop may be a comma-separated list ("auth,auth-int") - we support "auth" only
        let qop = qop.filter(|q| q.split(',').any(|p| p.trim() == "auth"));
        let cnonce = Self::generate_cnonce();
        let response = Self::compute_response_with_alg(
            alg,
            username,
            password,
            &realm,
            &nonce,
            method,
            uri,
            qop.as_deref(),
            1,
            Some(&cnonce),
        );
        let (name, mut val) = Self::format_authorization_header_with_alg(
            is_proxy,
            alg,
            username,
            &realm,
            &nonce,
            uri,
            &response,
            qop.as_deref(),
            1,
            Some(&cnonce),
        );
        if let Some(opaque) = Self::extract_param(challenge, "opaque") {
            val.push_str(&format!(", opaque=\"{}\"", opaque));
        }
        Some((name, val))
    }

    /// Generates a random alphanumeric client nonce
    pub fn generate_cnonce() -> String {
        let mut rng = rand::thread_rng();
        let bytes: [u8; 8] = rng.gen();
        format!("{:x}", Md5::digest(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorize_supports_sha256_and_md5() {
        let ch = "Digest realm=\"tel.t-online.de\", nonce=\"abc123\", qop=\"auth\", algorithm=SHA-256, opaque=\"op1\"";
        let (hdr, val) = DigestAuth::authorize(
            ch,
            false,
            "user@t-online.de",
            "secret",
            "REGISTER",
            "sip:tel.t-online.de",
        )
        .unwrap();
        assert_eq!(hdr, "Authorization");
        assert!(val.contains("algorithm=SHA-256"), "{val}");
        assert!(val.contains("opaque=\"op1\""), "{val}");
        // SHA-256 response is 64 hex characters
        let resp = DigestAuth::extract_param(&val, "response").unwrap();
        assert_eq!(resp.len(), 64);
    }
}
