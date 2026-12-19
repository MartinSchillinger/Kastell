//! Downloads the remote images of an HTML email, once the user allows them.
//!
//! The renderer asks for each image by its URL. Requests go out without
//! cookies or a referrer, only over HTTP(S), follow at most a few redirects,
//! and stop at [`ImageFetcher::MAX_BYTES`].

use std::time::Duration;

use crate::{Error, Result};

/// The HTTP client for remote images.
#[derive(Debug, Clone)]
pub struct ImageFetcher {
    client: reqwest::Client,
}

/// A downloaded image, or what the server said instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedImage {
    pub status: u16,
    pub bytes: Vec<u8>,
}

impl ImageFetcher {
    /// Larger images are not loaded.
    pub const MAX_BYTES: usize = 16 * 1024 * 1024;

    pub fn new() -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent("Kastell")
            .redirect(reqwest::redirect::Policy::limited(5))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { client })
    }

    pub async fn fetch(&self, url: &str) -> Result<FetchedImage> {
        let parsed = url::Url::parse(url)?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(invalid(std::io::ErrorKind::InvalidInput, format!("no images from {}: URLs", parsed.scheme())));
        }
        let mut response = self.client.get(parsed).send().await?;
        let status = response.status().as_u16();
        if response.content_length().is_some_and(|length| length > Self::MAX_BYTES as u64) {
            return Err(too_large(url));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if bytes.len() + chunk.len() > Self::MAX_BYTES {
                return Err(too_large(url));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(FetchedImage { status, bytes })
    }
}

fn too_large(url: &str) -> Error {
    invalid(std::io::ErrorKind::FileTooLarge, format!("image larger than {} bytes at {url}", ImageFetcher::MAX_BYTES))
}

fn invalid(kind: std::io::ErrorKind, message: String) -> Error {
    Error::Io(std::io::Error::new(kind, message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn fetches_images_without_cookies_or_referrer() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/logo.png"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"PNG".to_vec()))
            .mount(&server)
            .await;
        let fetcher = ImageFetcher::new().unwrap();
        let image = fetcher.fetch(&format!("{}/logo.png", server.uri())).await.unwrap();
        assert_eq!(image, FetchedImage { status: 200, bytes: b"PNG".to_vec() });
        let request = &server.received_requests().await.unwrap()[0];
        assert!(request.headers.get("cookie").is_none());
        assert!(request.headers.get("referer").is_none());
    }

    #[tokio::test]
    async fn refuses_other_schemes_and_huge_images() {
        let fetcher = ImageFetcher::new().unwrap();
        assert!(fetcher.fetch("file:///etc/passwd").await.is_err());
        assert!(fetcher.fetch("cid:logo").await.is_err());

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![0; ImageFetcher::MAX_BYTES + 1]))
            .mount(&server)
            .await;
        assert!(fetcher.fetch(&format!("{}/big.png", server.uri())).await.is_err());
    }
}
