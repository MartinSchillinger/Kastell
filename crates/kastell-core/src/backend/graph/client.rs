//! A thin Microsoft Graph client on reqwest.
//!
//! Graph allows an app four requests at a time per mailbox and answers
//! 429 (or 503) with `Retry-After` when it is asked too much. The client
//! keeps to both, follows `@odata.nextLink` pages and packs many small
//! requests into JSON batches of up to 20. Every request asks for
//! immutable ids, so that a message keeps its id when it moves to another
//! folder.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use futures_util::future::BoxFuture;
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use url::Url;

use crate::http::{HttpClient, LARGE, read_within};
use crate::{Error, Result};

/// Requests Graph lets one app run at once against one mailbox.
const CONCURRENT: usize = 4;
/// Requests in one JSON batch.
pub const BATCH: usize = 20;
/// How often a throttled request is tried again.
const RETRIES: u32 = 4;
/// The longest wait for `Retry-After` Kastell accepts before giving up.
const MAX_WAIT: Duration = Duration::from_secs(60);

/// Hands out a current access token, refreshed when it runs out.
pub trait TokenSource: Send + Sync {
    fn token(&self) -> BoxFuture<'_, Result<String>>;
}

/// A fixed token, for tests.
impl TokenSource for String {
    fn token(&self) -> BoxFuture<'_, Result<String>> {
        let token = self.clone();
        Box::pin(async move { Ok(token) })
    }
}

/// One request of a JSON batch.
#[derive(Debug, Clone)]
pub struct BatchRequest {
    pub method: Method,
    /// Relative to the API root, such as `me/messages/AAA=`.
    pub path: String,
    pub body: Option<Value>,
}

impl BatchRequest {
    pub fn get(path: impl Into<String>) -> Self {
        Self { method: Method::GET, path: path.into(), body: None }
    }

    pub fn new(method: Method, path: impl Into<String>, body: Option<Value>) -> Self {
        Self { method, path: path.into(), body }
    }
}

/// The answer to one request of a batch.
#[derive(Debug, Clone, PartialEq)]
pub struct BatchResponse {
    pub status: u16,
    pub body: Value,
}

impl BatchResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The body, or the error Graph gave.
    pub fn into_result(self) -> Result<Value> {
        if self.is_success() { Ok(self.body) } else { Err(graph_error(self.status, &self.body)) }
    }
}

/// A page of a collection.
#[derive(Debug, Deserialize)]
pub struct Page<T> {
    #[serde(default = "Vec::new")]
    pub value: Vec<T>,
    #[serde(rename = "@odata.nextLink", default)]
    pub next_link: Option<String>,
    #[serde(rename = "@odata.deltaLink", default)]
    pub delta_link: Option<String>,
    #[serde(rename = "@odata.count", default)]
    pub count: Option<u64>,
}

/// What a request sends.
enum Body {
    None,
    Json(Value),
    /// A whole message, base64 as Graph wants MIME.
    Mime(Vec<u8>),
}

/// A connection to Microsoft Graph for one account. Cheap to clone.
#[derive(Clone)]
pub struct GraphClient {
    http: HttpClient,
    api: Url,
    tokens: Arc<dyn TokenSource>,
    slots: Arc<Semaphore>,
}

impl std::fmt::Debug for GraphClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphClient").field("api", &self.api.as_str()).finish_non_exhaustive()
    }
}

impl GraphClient {
    /// `api` is the API root, such as `https://graph.microsoft.com/v1.0/`.
    pub fn new(http: impl Into<HttpClient>, api: Url, tokens: Arc<dyn TokenSource>) -> Self {
        let api = if api.path().ends_with('/') { api } else { Url::parse(&format!("{api}/")).unwrap_or(api) };
        Self { http: http.into(), api, tokens, slots: Arc::new(Semaphore::new(CONCURRENT)) }
    }

    pub fn api(&self) -> &Url {
        &self.api
    }

    /// The URL of a path relative to the API root, or of a link Graph
    /// gave (`@odata.nextLink`), which must point at the same server.
    fn url(&self, path_or_link: &str) -> Result<Url> {
        if path_or_link.starts_with("https://") || path_or_link.starts_with("http://") {
            let url = Url::parse(path_or_link)?;
            if url.origin() != self.api.origin() {
                return Err(Error::Graph { code: "foreignLink".into(), message: format!("link to {url}") });
            }
            return Ok(url);
        }
        Ok(self.api.join(path_or_link.trim_start_matches('/'))?)
    }

    /// Sends a request, waiting for a free slot and as long as Graph asks
    /// after throttling. Returns the status and the body.
    async fn send(&self, method: Method, path: &str, body: &Body, prefer: &[&str]) -> Result<(StatusCode, Vec<u8>)> {
        let url = self.url(path)?;
        let mut attempt = 0;
        loop {
            let token = self.tokens.token().await?;
            let (status, headers, bytes) = {
                let _slot = self.slots.acquire().await.expect("semaphore never closed");
                let mut prefers = vec!["IdType=\"ImmutableId\""];
                prefers.extend_from_slice(prefer);
                let request = |http: &reqwest::Client| {
                    http.request(method.clone(), url.clone())
                        .bearer_auth(token)
                        .header("Prefer", prefers.join(", "))
                        .header("Accept", "application/json")
                };
                let (media_type, data) = match body {
                    Body::None => ("", None),
                    Body::Json(value) => ("application/json", Some(serde_json::to_vec(value)?)),
                    Body::Mime(raw) => {
                        ("text/plain", Some(base64::engine::general_purpose::STANDARD.encode(raw).into_bytes()))
                    }
                };
                match data {
                    None => {
                        let response = request(&self.http).send().await?;
                        let response = read_within(response, LARGE).await?;
                        (response.status(), response.headers().clone(), response.bytes().await?.to_vec())
                    }
                    Some(data) => {
                        let request = |http: &reqwest::Client| request(http).header("Content-Type", media_type);
                        let answer = self.http.upload(data, request).await?;
                        (answer.status, answer.headers, answer.body)
                    }
                }
            };
            let wait = retry_after(&headers);
            let throttled = status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::SERVICE_UNAVAILABLE;
            if throttled && attempt < RETRIES {
                attempt += 1;
                let wait = wait.unwrap_or(Duration::from_secs(2u64.pow(attempt))).min(MAX_WAIT);
                tracing::debug!(?wait, %status, "Graph asks to wait");
                tokio::time::sleep(wait).await;
                continue;
            }
            if status == StatusCode::UNAUTHORIZED {
                return Err(Error::Unauthorized);
            }
            return Ok((status, bytes));
        }
    }

    /// A request whose answer must be a success; returns the body.
    async fn request(&self, method: Method, path: &str, body: Body, prefer: &[&str]) -> Result<Vec<u8>> {
        let (status, bytes) = self.send(method, path, &body, prefer).await?;
        if !status.is_success() {
            let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            return Err(graph_error(status.as_u16(), &value));
        }
        Ok(bytes)
    }

    /// GET a JSON resource.
    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        Ok(serde_json::from_slice(&self.request(Method::GET, path, Body::None, &[]).await?)?)
    }

    /// GET a page of a collection with at most `page_size` entries.
    pub async fn get_page<T: DeserializeOwned>(&self, path: &str, page_size: Option<u32>) -> Result<Page<T>> {
        let prefer = page_size.map(|n| format!("odata.maxpagesize={n}"));
        let prefer: Vec<&str> = prefer.iter().map(String::as_str).collect();
        Ok(serde_json::from_slice(&self.request(Method::GET, path, Body::None, &prefer).await?)?)
    }

    /// GET every page of a collection.
    pub async fn get_all<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        let mut all = Vec::new();
        let mut next = Some(path.to_owned());
        while let Some(link) = next {
            let page: Page<T> = self.get_page(&link, None).await?;
            all.extend(page.value);
            next = page.next_link;
        }
        Ok(all)
    }

    /// GET raw bytes, such as a message as MIME (`…/$value`).
    pub async fn get_bytes(&self, path: &str) -> Result<Vec<u8>> {
        self.request(Method::GET, path, Body::None, &[]).await
    }

    /// POST JSON; returns the answer (`null` if there is none).
    pub async fn post(&self, path: &str, body: Value) -> Result<Value> {
        json_or_null(&self.request(Method::POST, path, Body::Json(body), &[]).await?)
    }

    /// PATCH JSON; returns the changed resource.
    pub async fn patch(&self, path: &str, body: Value) -> Result<Value> {
        json_or_null(&self.request(Method::PATCH, path, Body::Json(body), &[]).await?)
    }

    pub async fn delete(&self, path: &str) -> Result<()> {
        self.request(Method::DELETE, path, Body::None, &[]).await.map(drop)
    }

    /// POST a whole message as MIME; returns the answer (`null` if none).
    pub async fn post_mime(&self, path: &str, raw: &[u8]) -> Result<Value> {
        json_or_null(&self.request(Method::POST, path, Body::Mime(raw.to_vec()), &[]).await?)
    }

    /// Uploads a large file to an upload session Graph handed out, in
    /// pieces. The session URL carries its own authorisation.
    pub async fn upload_session(&self, upload_url: &str, data: &[u8]) -> Result<()> {
        // Pieces must be multiples of 320 KiB; Graph takes up to 4 MB.
        const PIECE: usize = 320 * 1024 * 12;
        let total = data.len();
        for (index, piece) in data.chunks(PIECE).enumerate() {
            let start = index * PIECE;
            let end = start + piece.len() - 1;
            let mut attempt = 0;
            loop {
                let request = |http: &reqwest::Client| {
                    http.put(upload_url)
                        .header("Content-Range", format!("bytes {start}-{end}/{total}"))
                        .header("Content-Type", "application/octet-stream")
                };
                let answer = {
                    let _slot = self.slots.acquire().await.expect("semaphore never closed");
                    self.http.upload(piece.to_vec(), request).await?
                };
                let status = answer.status;
                let wait = retry_after(&answer.headers);
                if (status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()) && attempt < RETRIES {
                    attempt += 1;
                    tokio::time::sleep(wait.unwrap_or(Duration::from_secs(2u64.pow(attempt))).min(MAX_WAIT)).await;
                    continue;
                }
                if !status.is_success() {
                    let value = serde_json::from_slice(&answer.body).unwrap_or(Value::Null);
                    return Err(graph_error(status.as_u16(), &value));
                }
                break;
            }
        }
        Ok(())
    }

    /// Runs requests as JSON batches of [`BATCH`]; the answers come in the
    /// order of the requests. Requests Graph throttled are tried again.
    pub async fn batch(&self, requests: Vec<BatchRequest>) -> Result<Vec<BatchResponse>> {
        let mut answers = Vec::with_capacity(requests.len());
        for chunk in requests.chunks(BATCH) {
            answers.extend(self.batch_chunk(chunk).await?);
        }
        Ok(answers)
    }

    async fn batch_chunk(&self, requests: &[BatchRequest]) -> Result<Vec<BatchResponse>> {
        let mut answers: Vec<Option<BatchResponse>> = vec![None; requests.len()];
        let mut open: Vec<usize> = (0..requests.len()).collect();
        let mut attempt = 0;
        loop {
            let body = json!({
                "requests": open.iter().map(|&i| {
                    let request = &requests[i];
                    let mut entry = json!({
                        "id": i.to_string(),
                        "method": request.method.as_str(),
                        "url": format!("/{}", request.path.trim_start_matches('/')),
                    });
                    if let Some(body) = &request.body {
                        entry["body"] = body.clone();
                        entry["headers"] = json!({"Content-Type": "application/json"});
                    }
                    entry
                }).collect::<Vec<_>>()
            });
            #[derive(Deserialize)]
            struct Answer {
                id: String,
                status: u16,
                #[serde(default)]
                headers: serde_json::Map<String, Value>,
                #[serde(default)]
                body: Value,
            }
            #[derive(Deserialize)]
            struct Answers {
                responses: Vec<Answer>,
            }
            let bytes = self.request(Method::POST, "$batch", Body::Json(body), &[]).await?;
            let Answers { responses } = serde_json::from_slice(&bytes)?;
            let mut wait = None;
            let mut again = Vec::new();
            for answer in responses {
                let Ok(index) = answer.id.parse::<usize>() else { continue };
                if index >= requests.len() {
                    continue;
                }
                if (answer.status == 429 || answer.status == 503) && attempt < RETRIES {
                    let after = answer
                        .headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
                        .and_then(|(_, v)| v.as_str()?.parse::<u64>().ok())
                        .map(Duration::from_secs);
                    wait = wait.max(after);
                    again.push(index);
                    continue;
                }
                answers[index] = Some(BatchResponse { status: answer.status, body: answer.body });
            }
            if again.is_empty() {
                break;
            }
            attempt += 1;
            tokio::time::sleep(wait.unwrap_or(Duration::from_secs(2u64.pow(attempt))).min(MAX_WAIT)).await;
            open = again;
        }
        Ok(answers
            .into_iter()
            .map(|a| a.unwrap_or(BatchResponse { status: 500, body: json!({"error": {"code": "noAnswer"}}) }))
            .collect())
    }
}

fn json_or_null(bytes: &[u8]) -> Result<Value> {
    if bytes.iter().all(u8::is_ascii_whitespace) { Ok(Value::Null) } else { Ok(serde_json::from_slice(bytes)?) }
}

/// The wait Graph asks for, in seconds.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    headers.get("retry-after")?.to_str().ok()?.trim().parse::<u64>().ok().map(Duration::from_secs)
}

/// The error of a failed request, from Graph's `{"error": {"code", "message"}}`.
pub fn graph_error(status: u16, body: &Value) -> Error {
    if status == 401 {
        return Error::Unauthorized;
    }
    let error = &body["error"];
    let code = error["code"].as_str().map_or_else(|| format!("HTTP {status}"), str::to_owned);
    let message = error["message"].as_str().unwrap_or_default().to_owned();
    tracing::warn!(status, %code, %message, "Graph request failed");
    Error::Graph { code, message }
}

/// Whether an error says the resource is not there (any more).
pub fn is_not_found(error: &Error) -> bool {
    matches!(error, Error::Graph { code, .. } if code == "ErrorItemNotFound" || code == "itemNotFound" || code == "ResourceNotFound" || code == "HTTP 404")
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    fn client(server: &MockServer) -> GraphClient {
        let api = Url::parse(&format!("{}/v1.0/", server.uri())).unwrap();
        GraphClient::new(reqwest::Client::new(), api, Arc::new("token-1".to_owned()))
    }

    #[tokio::test]
    async fn follows_pages_and_asks_for_immutable_ids() {
        let server = MockServer::start().await;
        let next = format!("{}/v1.0/me/mailFolders?$skiptoken=2", server.uri());
        Mock::given(method("GET"))
            .and(path("/v1.0/me/mailFolders"))
            .and(header("authorization", "Bearer token-1"))
            .and(header("prefer", "IdType=\"ImmutableId\""))
            .respond_with(move |request: &Request| {
                if request.url.query().is_some_and(|q| q.contains("skiptoken")) {
                    ResponseTemplate::new(200).set_body_json(json!({"value": [{"id": "b"}]}))
                } else {
                    ResponseTemplate::new(200).set_body_json(json!({"value": [{"id": "a"}], "@odata.nextLink": next}))
                }
            })
            .mount(&server)
            .await;
        let all: Vec<Value> = client(&server).get_all("me/mailFolders").await.unwrap();
        assert_eq!(all, [json!({"id": "a"}), json!({"id": "b"})]);
    }

    #[tokio::test]
    async fn waits_as_long_as_graph_asks_after_throttling() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "1"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"mail": "ada@outlook.com"})))
            .mount(&server)
            .await;
        let started = std::time::Instant::now();
        let me: Value = client(&server).get("me").await.unwrap();
        assert_eq!(me["mail"], "ada@outlook.com");
        assert!(started.elapsed() >= Duration::from_millis(900), "Retry-After was ignored");
    }

    #[tokio::test]
    async fn reports_graph_errors_and_expired_tokens() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/messages/gone"))
            .respond_with(
                ResponseTemplate::new(404)
                    .set_body_json(json!({"error": {"code": "ErrorItemNotFound", "message": "not found"}})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET")).and(path("/v1.0/me")).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let client = client(&server);
        let error = client.get::<Value>("me/messages/gone").await.unwrap_err();
        assert!(is_not_found(&error), "{error}");
        assert!(matches!(client.get::<Value>("me").await, Err(Error::Unauthorized)));
    }

    #[tokio::test]
    async fn batches_keep_the_order_and_retry_throttled_requests() {
        let server = MockServer::start().await;
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = calls.clone();
        Mock::given(method("POST"))
            .and(path("/v1.0/$batch"))
            .respond_with(move |request: &Request| {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                let first = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
                let responses: Vec<Value> = body["requests"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .rev()
                    .map(|r| {
                        let id = r["id"].as_str().unwrap();
                        if first && id == "1" {
                            json!({"id": id, "status": 429, "headers": {"Retry-After": "0"}})
                        } else {
                            json!({"id": id, "status": 200, "body": {"url": r["url"]}})
                        }
                    })
                    .collect();
                ResponseTemplate::new(200).set_body_json(json!({"responses": responses}))
            })
            .mount(&server)
            .await;
        let requests: Vec<BatchRequest> = (0..25).map(|i| BatchRequest::get(format!("me/messages/{i}"))).collect();
        let answers = client(&server).batch(requests).await.unwrap();
        assert_eq!(answers.len(), 25);
        for (i, answer) in answers.iter().enumerate() {
            assert_eq!(answer.body["url"], format!("/me/messages/{i}"));
        }
        // Two chunks (20 + 5), and the throttled request once more.
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn refuses_links_to_other_servers() {
        let server = MockServer::start().await;
        let error = client(&server).get::<Value>("https://evil.example/steal").await.unwrap_err();
        assert!(matches!(error, Error::Graph { code, .. } if code == "foreignLink"));
    }

    #[tokio::test]
    async fn sends_mime_as_base64() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1.0/me/sendMail"))
            .and(header("content-type", "text/plain"))
            .respond_with(|request: &Request| {
                let raw = base64::engine::general_purpose::STANDARD.decode(&request.body).unwrap();
                assert_eq!(raw, b"Subject: Hi\r\n\r\nHallo");
                ResponseTemplate::new(202)
            })
            .expect(1)
            .mount(&server)
            .await;
        let answer = client(&server).post_mime("me/sendMail", b"Subject: Hi\r\n\r\nHallo").await.unwrap();
        assert_eq!(answer, Value::Null);
    }
}
