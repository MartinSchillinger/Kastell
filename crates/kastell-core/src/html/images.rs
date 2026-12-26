//! Downloads the remote images of an HTML email, once the user allows them.
//!
//! The renderer asks for each image by its URL. Requests go out without
//! cookies or a referrer, only over HTTP(S), follow at most a few redirects,
//! and stop at [`ImageFetcher::MAX_BYTES`].

use std::time::Duration;

use futures_util::StreamExt as _;
use url::Url;

use super::{RemoteCopies, data_url};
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
        let parsed = Url::parse(url)?;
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

    /// Downloads images to embed them in a page, a few at a time. Those
    /// that do not load, or not within `limit` all together, are left out,
    /// as the reader leaves them out.
    pub async fn copies(&self, urls: &[Url], limit: Duration) -> RemoteCopies {
        let mut copies = RemoteCopies::new();
        let downloads = futures_util::stream::iter(urls.iter().cloned())
            .map(|url| async move {
                let image = match self.fetch(url.as_str()).await {
                    Ok(image) if image.status == 200 => image,
                    Ok(image) => {
                        tracing::info!(status = image.status, "a remote image did not load");
                        return None;
                    }
                    Err(error) => {
                        tracing::info!(%error, "a remote image did not load");
                        return None;
                    }
                };
                Some((url, data_url(media_type_of(&image.bytes)?, &image.bytes)))
            })
            .buffer_unordered(8);
        let mut downloads = std::pin::pin!(downloads);
        let collect = async {
            while let Some(copy) = downloads.next().await {
                copies.extend(copy);
            }
        };
        if tokio::time::timeout(limit, collect).await.is_err() {
            tracing::info!("not every remote image loaded in time");
        }
        copies
    }
}

/// The type of an image by its first bytes: servers are often wrong about it.
pub(crate) fn media_type_of(bytes: &[u8]) -> Option<&'static str> {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_ascii_lowercase();
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        [_, _, _, _, b'f', b't', b'y', b'p', b'a', b'v', b'i', ..] => "image/avif",
        [b'B', b'M', ..] => "image/bmp",
        _ if start.contains("<svg") => "image/svg+xml",
        _ => return None,
    })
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
    #[tokio::test]
    async fn copies_what_loads_in_time() {
        let server = MockServer::start().await;
        let answer = |name: &'static str, answer: ResponseTemplate| {
            Mock::given(method("GET")).and(path(name)).respond_with(answer).mount(&server)
        };
        let gif = || ResponseTemplate::new(200).set_body_bytes(b"GIF89a".to_vec());
        answer("/ok.gif", gif()).await;
        answer("/page", ResponseTemplate::new(200).set_body_string("<html>Sign in</html>")).await;
        answer("/slow.gif", gif().set_delay(Duration::from_secs(20))).await;
        let url = |name: &str| Url::parse(&format!("{}{name}", server.uri())).unwrap();
        let urls = ["/slow.gif", "/ok.gif", "/page", "/gone.gif"].map(url);
        let copies = ImageFetcher::new().unwrap().copies(&urls, Duration::from_secs(2)).await;
        assert_eq!(copies, RemoteCopies::from([(url("/ok.gif"), data_url("image/gif", b"GIF89a"))]));
    }
}
