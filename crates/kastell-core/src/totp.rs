//! Time-based one-time passwords (TOTP, RFC 6238) for setting up
//! two-factor sign-in: a new secret, the `otpauth://` link authenticator
//! apps read from a QR code, and checking a code before the server is told,
//! so that a mistyped setup cannot lock anyone out.
//!
//! The parameters are the ones every authenticator app knows and Stalwart
//! expects: SHA-1, six digits, 30 seconds, a 160-bit secret.

use hmac::{Hmac, Mac};
use sha1::Sha1;

const DIGITS: u32 = 6;
const PERIOD: u64 = 30;

/// A shared TOTP secret, base32 without padding as apps show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// A new random secret of 160 bits.
    pub fn generate() -> Self {
        let bytes: [u8; 20] = rand::random();
        Self(data_encoding::BASE32_NOPAD.encode(&bytes))
    }

    /// The secret as typed into an app by hand, in groups of four.
    pub fn grouped(&self) -> String {
        self.0.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(" ")
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The `otpauth://totp/` link for apps, labelled with the account.
    pub fn url(&self, issuer: &str, account: &str) -> String {
        let enc = |s: &str| percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string();
        format!(
            "otpauth://totp/{}:{}?secret={}&issuer={}&algorithm=SHA1&digits={DIGITS}&period={PERIOD}",
            enc(issuer),
            enc(account),
            self.0,
            enc(issuer)
        )
    }

    /// The code for the period that contains `unix_secs`.
    pub fn code_at(&self, unix_secs: u64) -> String {
        let key = data_encoding::BASE32_NOPAD.decode(self.0.as_bytes()).unwrap_or_default();
        let mut mac = Hmac::<Sha1>::new_from_slice(&key).expect("HMAC takes keys of any length");
        mac.update(&(unix_secs / PERIOD).to_be_bytes());
        let hash = mac.finalize().into_bytes();
        let offset = usize::from(hash[hash.len() - 1] & 0x0f);
        let value =
            u32::from_be_bytes([hash[offset], hash[offset + 1], hash[offset + 2], hash[offset + 3]]) & 0x7fff_ffff;
        format!("{:0width$}", value % 10u32.pow(DIGITS), width = DIGITS as usize)
    }

    /// Whether `code` is right now, allowing one period of clock drift
    /// either way like the server does. Spaces in the code are ignored.
    pub fn verify(&self, code: &str, unix_secs: u64) -> bool {
        let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        code.len() == DIGITS as usize
            && [unix_secs.saturating_sub(PERIOD), unix_secs, unix_secs + PERIOD]
                .iter()
                .any(|t| self.code_at(*t) == code)
    }
}

/// Seconds since 1970, for [`Secret::code_at`] and [`Secret::verify`].
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default()
}

/// The link as a QR code in SVG, black on white with a quiet zone, for an
/// app's camera.
pub fn qr_svg(text: &str) -> String {
    use qrcodegen::{QrCode, QrCodeEcc};
    let Ok(qr) = QrCode::encode_text(text, QrCodeEcc::Medium) else { return String::new() };
    let border = 4;
    let size = qr.size() + 2 * border;
    let mut path = String::new();
    for y in 0..qr.size() {
        for x in 0..qr.size() {
            if qr.get_module(x, y) {
                path.push_str(&format!("M{},{}h1v1h-1z", x + border, y + border));
            }
        }
    }
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {size} {size}\" shape-rendering=\"crispEdges\">\
         <rect width=\"100%\" height=\"100%\" fill=\"#FFFFFF\"/><path d=\"{path}\" fill=\"#000000\"/></svg>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The SHA-1 test vectors of RFC 6238, appendix B (eight digits there,
    /// so the last six are compared).
    #[test]
    fn matches_the_rfc_test_vectors() {
        let secret = Secret(data_encoding::BASE32_NOPAD.encode(b"12345678901234567890"));
        for (time, code) in
            [(59, "94287082"), (1_111_111_109, "07081804"), (1_234_567_890, "89005924"), (2_000_000_000, "69279037")]
        {
            assert_eq!(secret.code_at(time), code[2..], "at {time}");
        }
    }

    #[test]
    fn accepts_one_period_of_drift_and_spaces() {
        let secret = Secret::generate();
        assert_eq!(secret.as_str().len(), 32);
        let now = 1_800_000_000;
        let code = secret.code_at(now);
        assert!(secret.verify(&code, now));
        assert!(secret.verify(&format!("{} {}", &code[..3], &code[3..]), now + 30));
        assert!(secret.verify(&code, now - 30));
        assert!(!secret.verify(&code, now + 90));
        assert!(!secret.verify("12345", now));
        assert_ne!(Secret::generate(), secret);
    }

    #[test]
    fn builds_the_link_and_qr_code() {
        let secret = Secret("JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP".into());
        assert_eq!(
            secret.url("Kastell", "martin@kastell.test"),
            "otpauth://totp/Kastell:martin%40kastell%2Etest?secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP&issuer=Kastell&algorithm=SHA1&digits=6&period=30"
        );
        assert_eq!(secret.grouped(), "JBSW Y3DP EHPK 3PXP JBSW Y3DP EHPK 3PXP");
        let svg = qr_svg(&secret.url("Kastell", "a@b.c"));
        assert!(svg.starts_with("<svg") && svg.contains("h1v1h-1z"));
    }
}
