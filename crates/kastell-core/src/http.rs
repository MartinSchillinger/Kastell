//! Shared HTTP client configuration.

use std::convert::Infallible;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use reqwest::header::HeaderMap;
use reqwest::redirect::{Attempt, Policy};
use reqwest::{RequestBuilder, Response, StatusCode};
use tokio::sync::watch;
use tokio::time::timeout;
use url::Url;

use crate::jmap::require_secure;
use crate::{Error, Result};

/// How long to wait for a connection.
const CONNECT: Duration = Duration::from_secs(10);

/// How long a server may be silent. There is no limit for a whole
/// transfer: a large one on a slow line may take as long as it needs.
const SILENCE: Duration = Duration::from_secs(60);

/// How long a server may be silent once it was given a whole upload. The
/// system still holds the last few megabytes then, which take a while on a
/// slow line.
const SILENCE_AFTER_UPLOAD: Duration = Duration::from_secs(300);

/// How much of an upload is handed over at a time.
const PIECE: usize = 64 * 1024;

/// How much one answer of an account's own server may have, such as a list of
/// events or a message with its text.
pub const LARGE: usize = 512 * 1024 * 1024;

/// How much an answer may have that is a short description or a key. Servers
/// that anyone can name in a message are only asked for those.
pub const SMALL: usize = 4 * 1024 * 1024;

/// The answer with its whole content, which was read up to `limit` bytes. A
/// longer one is an error: it could fill the memory.
pub async fn read_within(mut response: Response, limit: usize) -> Result<Response> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > limit {
            return Err(too_long());
        }
        body.extend_from_slice(&chunk);
    }
    let mut read = http::Response::new(body);
    *read.status_mut() = response.status();
    *read.headers_mut() = std::mem::take(response.headers_mut());
    Ok(read.into())
}

fn too_long() -> Error {
    Error::Io(io::Error::new(io::ErrorKind::InvalidData, "the answer of the server is too long"))
}

/// Options for the HTTP client used by discovery, OAuth and JMAP.
#[derive(Debug, Clone, Default)]
pub struct HttpOptions {
    /// Accept self-signed or otherwise invalid TLS certificates.
    ///
    /// Only meant for local test servers. The desktop app never sets this.
    pub accept_invalid_certs: bool,
}

/// An HTTP client. Requests made with it directly fail once the server is
/// silent for a minute.
///
/// That clock also runs while a request is being sent, so uploads go through
/// [`HttpClient::upload`], and connections that stay open for news through
/// [`HttpClient::without_limits`].
#[derive(Debug, Clone)]
pub struct HttpClient {
    limited: reqwest::Client,
    unlimited: reqwest::Client,
}

impl std::ops::Deref for HttpClient {
    type Target = reqwest::Client;

    fn deref(&self) -> &reqwest::Client {
        &self.limited
    }
}

/// A client with limits of its own, such as in tests.
impl From<reqwest::Client> for HttpClient {
    fn from(client: reqwest::Client) -> Self {
        Self { limited: client.clone(), unlimited: client }
    }
}

/// The answer to an upload.
#[derive(Debug)]
pub struct UploadAnswer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl HttpClient {
    /// The client for requests whose waits the caller limits itself.
    pub fn without_limits(&self) -> &reqwest::Client {
        &self.unlimited
    }

    /// Sends `data` with the request that `build` makes. Fails when nothing
    /// can be sent for a minute, however long the whole upload takes.
    pub async fn upload(
        &self,
        data: impl Into<Bytes>,
        build: impl FnOnce(&reqwest::Client) -> RequestBuilder,
    ) -> Result<UploadAnswer> {
        self.upload_within(data.into(), build, SILENCE, SILENCE_AFTER_UPLOAD).await
    }

    async fn upload_within(
        &self,
        data: Bytes,
        build: impl FnOnce(&reqwest::Client) -> RequestBuilder,
        silence: Duration,
        after_upload: Duration,
    ) -> Result<UploadAnswer> {
        let (progress, mut watched) = watch::channel(data.is_empty());
        let body = reqwest::Body::wrap(Pieces { data, progress });
        let answer = build(&self.unlimited).body(body).send();
        let stalled = async {
            while !*watched.borrow_and_update() {
                match timeout(silence, watched.changed()).await {
                    Ok(Ok(())) => {}
                    // The body is no longer needed.
                    Ok(Err(_)) => break,
                    Err(_) => return,
                }
            }
            tokio::time::sleep(after_upload).await;
        };
        let mut response = tokio::select! {
            answer = answer => answer?,
            () = stalled => return Err(silent()),
        };
        let mut body = Vec::new();
        while let Some(chunk) = timeout(silence, response.chunk()).await.map_err(|_| silent())?? {
            if body.len() + chunk.len() > LARGE {
                return Err(too_long());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(UploadAnswer { status: response.status(), headers: std::mem::take(response.headers_mut()), body })
    }
}

/// The error when a server is silent for too long.
fn silent() -> Error {
    Error::Io(io::Error::new(io::ErrorKind::TimedOut, "the server stopped answering"))
}

/// A request body that tells `progress` about each piece it hands over, and
/// whether it was the last one.
struct Pieces {
    data: Bytes,
    progress: watch::Sender<bool>,
}

impl http_body::Body for Pieces {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<http_body::Frame<Bytes>, Infallible>>> {
        if self.data.is_empty() {
            return Poll::Ready(None);
        }
        let length = self.data.len().min(PIECE);
        let piece = self.data.split_to(length);
        self.progress.send_replace(self.data.is_empty());
        Poll::Ready(Some(Ok(http_body::Frame::data(piece))))
    }

    fn is_end_stream(&self) -> bool {
        self.data.is_empty()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact(self.data.len() as u64)
    }
}

/// Builds the HTTP client with Kastell's defaults.
pub fn client(options: &HttpOptions) -> Result<HttpClient> {
    client_within(options, SILENCE)
}

/// [`client`] with another limit, for tests.
pub(crate) fn client_within(options: &HttpOptions, silence: Duration) -> Result<HttpClient> {
    let builder = || {
        reqwest::Client::builder()
            .user_agent(concat!("Kastell/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(CONNECT)
            .redirect(Policy::custom(follow))
            .tls_danger_accept_invalid_certs(options.accept_invalid_certs)
    };
    Ok(HttpClient { limited: builder().read_timeout(silence).build()?, unlimited: builder().build()? })
}

/// How many redirects one request follows.
const MAX_REDIRECTS: usize = 10;

/// Follows redirects like reqwest does by default, but never from an
/// encrypted connection to an open one: a redirected request can carry
/// tokens in its body.
fn follow(attempt: Attempt) -> reqwest::redirect::Action {
    if attempt.previous().len() >= MAX_REDIRECTS {
        return attempt.error("too many redirects");
    }
    match attempt.previous().last().map_or(Ok(()), |from| stays_encrypted(from, attempt.url())) {
        Ok(()) => attempt.follow(),
        Err(error) => attempt.error(error),
    }
}

fn stays_encrypted(from: &Url, to: &Url) -> Result<()> {
    if from.scheme() == "https" { require_secure(to) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::Error;

    #[test]
    fn redirects_never_leave_encryption() {
        let check = |from: &str, to: &str| stays_encrypted(&Url::parse(from).unwrap(), &Url::parse(to).unwrap());
        assert!(check("https://a.example/x", "https://b.example/y").is_ok());
        assert!(check("http://a.example/x", "http://b.example/y").is_ok());
        assert!(check("https://a.example/x", "http://127.0.0.1/y").is_ok());
        assert!(
            matches!(check("https://a.example/x", "http://a.example/x"), Err(Error::Insecure(host)) if host == "a.example")
        );
    }

    #[tokio::test]
    async fn follows_redirects_but_not_forever() {
        let server = MockServer::start().await;
        let to = |target: &str| ResponseTemplate::new(302).insert_header("Location", target);
        Mock::given(path("/start")).respond_with(to("/end")).mount(&server).await;
        Mock::given(path("/end")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
        Mock::given(path("/loop")).respond_with(to("/loop")).mount(&server).await;
        let http = client(&HttpOptions::default()).unwrap();
        assert_eq!(http.get(format!("{}/start", server.uri())).send().await.unwrap().status(), 200);
        assert!(http.get(format!("{}/loop", server.uri())).send().await.unwrap_err().is_redirect());
    }

    const SHORT: Duration = Duration::from_millis(500);

    /// A server for one request: `serve` gets the connection.
    async fn raw<F: Future<Output = ()> + Send + 'static>(
        serve: impl FnOnce(tokio::net::TcpStream) -> F + Send + 'static,
    ) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { serve(listener.accept().await.unwrap().0).await });
        url
    }

    /// Answers with ten bytes, `pause` apart, of which it sends only `sent`.
    async fn drips(mut stream: tokio::net::TcpStream, pause: Duration, sent: usize) {
        assert!(stream.read(&mut [0; 4096]).await.unwrap() > 0);
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n").await.unwrap();
        for _ in 0..sent {
            tokio::time::sleep(pause).await;
            if stream.write_all(b"x").await.is_err() {
                return;
            }
        }
        std::future::pending::<()>().await;
    }

    /// Keeps the connection open and does nothing.
    async fn silent_server(_open: tokio::net::TcpStream) {
        std::future::pending().await
    }

    #[tokio::test]
    async fn slow_downloads_go_on_and_silent_ones_end() {
        let http = client_within(&HttpOptions::default(), SHORT).unwrap();
        let url = raw(|stream| drips(stream, SHORT / 4, 10)).await;
        let started = std::time::Instant::now();
        let body = http.get(url).send().await.unwrap().bytes().await.unwrap();
        assert_eq!(body.len(), 10);
        assert!(started.elapsed() > SHORT * 2, "the whole download took longer than a silence may");

        let url = raw(|stream| drips(stream, SHORT / 4, 3)).await;
        assert!(http.get(url).send().await.unwrap().bytes().await.unwrap_err().is_timeout());

        // Not even an answer.
        let url = raw(silent_server).await;
        assert!(http.get(url).send().await.unwrap_err().is_timeout());
    }

    /// Reads a request of `size` bytes, then answers. Each piece takes `pause`.
    async fn reads_slowly(mut stream: tokio::net::TcpStream, size: usize, pause: Duration) {
        let mut buffer = vec![0; size / 10];
        let mut read = 0;
        while read < size {
            tokio::time::sleep(pause).await;
            for _ in 0..buffer.len() / 4096 {
                read += stream.read(&mut buffer[..4096]).await.unwrap();
                if read >= size {
                    break;
                }
            }
        }
        stream.write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\nRetry-After: 7\r\n\r\nok").await.unwrap();
        std::future::pending::<()>().await;
    }

    #[tokio::test]
    async fn slow_uploads_go_on_and_stuck_ones_end() {
        // More than the system takes at once.
        const SIZE: usize = 40 * 1024 * 1024;
        let http = client(&HttpOptions::default()).unwrap();
        let data = Bytes::from(vec![b'x'; SIZE]);
        let upload = |url: String, after| {
            let (http, data) = (&http, data.clone());
            async move { http.upload_within(data, |http| http.post(url), SHORT, after).await }
        };
        let url = raw(|stream| reads_slowly(stream, SIZE, SHORT / 4)).await;
        let started = std::time::Instant::now();
        let answer = upload(url, SHORT * 4).await.unwrap();
        assert!(started.elapsed() > SHORT * 2, "the whole upload took longer than a silence may");
        assert_eq!((answer.status, answer.body.as_slice()), (StatusCode::CREATED, b"ok".as_slice()));
        assert_eq!(answer.headers["retry-after"], "7");

        let timed_out = |result: Result<UploadAnswer>| matches!(result, Err(Error::Io(error)) if error.kind() == io::ErrorKind::TimedOut);
        // The server stops reading.
        let url = raw(silent_server).await;
        let started = std::time::Instant::now();
        assert!(timed_out(upload(url, SHORT * 100).await));
        assert!(started.elapsed() < SHORT * 20);
        // It reads everything and never answers.
        let url = raw(|mut stream| async move {
            tokio::io::copy(&mut stream, &mut tokio::io::sink()).await.ok();
        })
        .await;
        assert!(timed_out(upload(url, SHORT).await));
    }

    #[tokio::test]
    async fn reads_only_so_much() {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(201).set_body_raw("0123456789", "text/x-test");
        Mock::given(path("/")).respond_with(answer).mount(&server).await;
        let http = client(&HttpOptions::default()).unwrap();
        let get = async || http.get(server.uri()).send().await.unwrap();
        let read = read_within(get().await, 10).await.unwrap();
        assert_eq!(
            (read.status(), read.headers()["content-type"].as_bytes()),
            (StatusCode::CREATED, &b"text/x-test"[..])
        );
        assert_eq!(read.text().await.unwrap(), "0123456789");
        assert!(
            matches!(read_within(get().await, 9).await, Err(Error::Io(error)) if error.kind() == io::ErrorKind::InvalidData)
        );
    }

    #[tokio::test]
    async fn uploads_say_how_long_they_are() {
        let server = MockServer::start().await;
        Mock::given(path("/up")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
        let http = client(&HttpOptions::default()).unwrap();
        for size in [0, 1, PIECE, PIECE * 2 + 1] {
            let url = format!("{}/up", server.uri());
            http.upload(vec![b'x'; size], |http| http.post(url)).await.unwrap();
        }
        let requests = server.received_requests().await.unwrap();
        let lengths: Vec<_> = requests.iter().map(|r| r.headers.get("content-length").cloned()).collect();
        assert_eq!(requests.iter().map(|r| r.body.len()).collect::<Vec<_>>(), [0, 1, 65_536, 131_073]);
        // Without a body there is no length either.
        assert_eq!(lengths, [None, Some("1"), Some("65536"), Some("131073")].map(|l| l.map(|l| l.parse().unwrap())));
    }
}
