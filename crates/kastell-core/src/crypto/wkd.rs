//! Web Key Directory: looks up the public key of an address on the web
//! server of its domain (draft-koch-openpgp-webkey-service).

use sha1::{Digest, Sha1};
use url::Url;

use super::openpgp::Certificate;
use crate::Result;
use crate::http::{SMALL, read_within};

const ZBASE32: &[u8; 32] = b"ybndrfg8ejkmcpqxot1uwisza345h769";

/// z-base-32, as WKD uses it for the hashed local part.
fn zbase32(data: &[u8]) -> String {
    let mut out = String::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for &byte in data {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(ZBASE32[((buffer >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(ZBASE32[((buffer << (5 - bits)) & 31) as usize]));
    }
    out
}

/// The two places a key can be published: the advanced method (on the
/// `openpgpkey` subdomain) first, then the direct one.
pub fn urls(email: &str) -> Option<[Url; 2]> {
    let (local, domain) = email.rsplit_once('@')?;
    let domain = domain.to_lowercase();
    let hash = zbase32(&Sha1::digest(local.to_lowercase().as_bytes()));
    let local = percent_encoding::utf8_percent_encode(local, percent_encoding::NON_ALPHANUMERIC);
    let advanced =
        Url::parse(&format!("https://openpgpkey.{domain}/.well-known/openpgpkey/{domain}/hu/{hash}?l={local}")).ok()?;
    let direct = Url::parse(&format!("https://{domain}/.well-known/openpgpkey/hu/{hash}?l={local}")).ok()?;
    Some([advanced, direct])
}

/// Asks the given URLs in order and returns the first certificate that is
/// published for `email` and can encrypt.
pub async fn fetch(http: &reqwest::Client, email: &str, urls: &[Url]) -> Result<Option<Certificate>> {
    for url in urls {
        let response = match http.get(url.clone()).send().await {
            Ok(response) if response.status().is_success() => response,
            // Not published there, or no such server: try the next place.
            Ok(_) | Err(_) => continue,
        };
        let body = read_within(response, SMALL).await?.bytes().await?;
        let found = Certificate::parse_all(&body).unwrap_or_default();
        if let Some(certificate) =
            found.into_iter().find(|certificate| certificate.has_email(email) && certificate.can_encrypt())
        {
            return Ok(Some(certificate));
        }
    }
    Ok(None)
}

/// Looks up the key of an address in its domain's Web Key Directory.
pub async fn lookup(http: &reqwest::Client, email: &str) -> Result<Option<Certificate>> {
    let Some(urls) = urls(email) else { return Ok(None) };
    fetch(http, email, &urls).await
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::crypto::openpgp::SecretKey;

    #[test]
    fn builds_the_urls_from_the_draft() {
        // The example from draft-koch-openpgp-webkey-service, section 3.1.
        let [advanced, direct] = urls("Joe.Doe@Example.ORG").unwrap();
        assert_eq!(
            advanced.as_str(),
            "https://openpgpkey.example.org/.well-known/openpgpkey/example.org/hu/iy9q119eutrkn8s1mk4r39qejnbu3n5q?l=Joe%2EDoe"
        );
        assert_eq!(
            direct.as_str(),
            "https://example.org/.well-known/openpgpkey/hu/iy9q119eutrkn8s1mk4r39qejnbu3n5q?l=Joe%2EDoe"
        );
        assert!(urls("no-at-sign").is_none());
    }

    #[tokio::test]
    async fn fetches_the_key_for_the_address() {
        let server = MockServer::start().await;
        let joe = SecretKey::generate("Joe", "joe.doe@example.org", "pw").unwrap().certificate();
        let other = SecretKey::generate("Eve", "eve@example.org", "pw").unwrap().certificate();
        Mock::given(method("GET"))
            .and(path("/direct"))
            .and(query_param("l", "Joe.Doe"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(joe.to_bytes().unwrap()))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/wrong"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(other.to_bytes().unwrap()))
            .mount(&server)
            .await;
        let base = Url::parse(&server.uri()).unwrap();
        let url = |p: &str| base.join(&format!("{p}?l=Joe.Doe")).unwrap();
        let http = reqwest::Client::new();

        // The advanced place is missing (404), the direct one has the key.
        let found = fetch(&http, "Joe.Doe@example.org", &[url("missing"), url("direct")]).await.unwrap();
        assert_eq!(found.unwrap().fingerprint(), joe.fingerprint());
        // A key for someone else does not count.
        assert!(fetch(&http, "joe.doe@example.org", &[url("wrong")]).await.unwrap().is_none());
        // An unreachable server is no error, just no key.
        let nowhere = Url::parse("http://127.0.0.1:9/hu/x").unwrap();
        assert!(fetch(&http, "joe.doe@example.org", &[nowhere]).await.unwrap().is_none());
    }
}
