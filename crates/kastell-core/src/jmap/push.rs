//! Push notifications: over a WebSocket (RFC 8887) when the server offers
//! one, else over the JMAP event source (RFC 8620, section 7.3).

use std::collections::BTreeMap;

use serde::Deserialize;

use futures_util::{SinkExt, StreamExt};
use reqwest_websocket::{Message, Upgrade};

use super::{JmapClient, capability};
use crate::{Error, Result};

/// Which data types changed, per account: `{accountId: {"Email": state}}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StateChange {
    pub changed: BTreeMap<String, BTreeMap<String, String>>,
}

impl StateChange {
    /// Whether any of the data types changed in the account.
    pub fn touches(&self, account_id: &str, data_types: &[&str]) -> bool {
        self.changed.get(account_id).is_some_and(|types| data_types.iter().any(|t| types.contains_key(*t)))
    }
}

/// How push notifications arrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushTransport {
    WebSocket,
    EventSource,
}

/// One server-sent event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
}

/// Splits a `text/event-stream` into events. Bytes arrive in arbitrary
/// chunks, so incomplete lines are kept until the rest arrives.
#[derive(Debug, Default)]
pub struct SseParser {
    buffer: Vec<u8>,
    event: String,
    data: Vec<String>,
}

impl SseParser {
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
            let raw: Vec<u8> = self.buffer.drain(..=end).collect();
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    let event = if self.event.is_empty() { "message".to_owned() } else { self.event.clone() };
                    events.push(SseEvent { event, data: self.data.join("\n") });
                }
                self.event.clear();
                self.data.clear();
                continue;
            }
            if line.starts_with(':') {
                continue; // comment, used as keep-alive
            }
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => self.event = value.to_owned(),
                "data" => self.data.push(value.to_owned()),
                _ => {}
            }
        }
        events
    }
}

/// Seconds between keep-alive pings requested from the server.
const PING_SECS: u64 = 60;

/// How long the server may take to open the connection. After that, only
/// missing pings end it.
const ANSWER: std::time::Duration = std::time::Duration::from_secs(60);

impl JmapClient {
    /// Listens for state changes until the connection closes or fails.
    /// Uses a WebSocket if the server offers push over one, and the event
    /// source if not or if the WebSocket cannot be opened.
    pub async fn listen(&self, on_change: impl FnMut(StateChange)) -> Result<()> {
        self.listen_over(None, on_change).await
    }

    /// Like [`Self::listen`], over the given transport (`None` picks one).
    pub async fn listen_over(
        &self,
        transport: Option<PushTransport>,
        mut on_change: impl FnMut(StateChange),
    ) -> Result<()> {
        if transport != Some(PushTransport::EventSource) {
            let opened = match self.websocket_url() {
                Some(url) => self.open_websocket(&url).await,
                None => Err(Error::MissingCapability(capability::WEBSOCKET.into())),
            };
            match opened {
                Ok(socket) => return listen_websocket(socket, &mut on_change).await,
                Err(error) if transport == Some(PushTransport::WebSocket) => return Err(error),
                Err(error) => tracing::info!(%error, "no WebSocket, using the event source"),
            }
        }
        self.listen_event_source(on_change).await
    }

    /// The URL of the WebSocket, if the server pushes over it.
    pub fn websocket_url(&self) -> Option<url::Url> {
        let capability = self.session().capabilities.get(capability::WEBSOCKET)?;
        if !capability.get("supportsPush").and_then(serde_json::Value::as_bool).unwrap_or(false) {
            return None;
        }
        let mut url = self.resolve(capability.get("url")?.as_str()?).ok()?;
        let scheme = match url.scheme() {
            "wss" => "https",
            "ws" => "http",
            other => other,
        }
        .to_owned();
        url.set_scheme(&scheme).ok()?;
        Some(url)
    }

    /// Opens the WebSocket and asks for push notifications of every type.
    async fn open_websocket(&self, url: &url::Url) -> Result<reqwest_websocket::WebSocket> {
        let request = self.credentials().apply(self.http().without_limits().get(url.clone()));
        let answer = request.upgrade().protocols(["jmap"]).send();
        let response = tokio::time::timeout(ANSWER, answer).await.map_err(|_| timed_out())?.map_err(websocket_error)?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        let mut socket = response.into_websocket().await.map_err(websocket_error)?;
        let enable = serde_json::json!({"@type": "WebSocketPushEnable", "dataTypes": null});
        socket.send(Message::Text(enable.to_string())).await.map_err(websocket_error)?;
        Ok(socket)
    }

    async fn listen_event_source(&self, mut on_change: impl FnMut(StateChange)) -> Result<()> {
        let template = &self.session().event_source_url;
        if template.is_empty() {
            return Err(Error::MissingCapability("eventSourceUrl".into()));
        }
        let url =
            template.replace("{types}", "*").replace("{closeafter}", "no").replace("{ping}", &PING_SECS.to_string());
        let url = self.resolve(&url)?;
        let request = self.http().without_limits().get(url.clone()).header("Accept", "text/event-stream");
        let answer = self.credentials().apply(request).send();
        let mut response = tokio::time::timeout(ANSWER, answer).await.map_err(|_| timed_out())??;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        if !status.is_success() {
            return Err(Error::from_status(status.as_u16(), url.to_string()));
        }
        let mut parser = SseParser::default();
        // A missed ping means the connection is dead.
        let timeout = std::time::Duration::from_secs(PING_SECS * 2 + 10);
        while let Some(chunk) = tokio::time::timeout(timeout, response.chunk()).await.map_err(|_| timed_out())?? {
            for event in parser.feed(&chunk) {
                if event.event == "state"
                    && let Ok(change) = serde_json::from_str::<StateChange>(&event.data)
                {
                    on_change(change);
                }
            }
        }
        Ok(())
    }
}

/// Reads state changes from the WebSocket until it closes. Pings the server
/// now and then; silence for longer than that means the connection is dead.
async fn listen_websocket(
    mut socket: reqwest_websocket::WebSocket,
    on_change: &mut impl FnMut(StateChange),
) -> Result<()> {
    let interval = std::time::Duration::from_secs(PING_SECS);
    let mut last_heard = tokio::time::Instant::now();
    loop {
        let message = match tokio::time::timeout(interval, socket.next()).await {
            Ok(Some(message)) => message.map_err(websocket_error)?,
            Ok(None) => return Ok(()),
            Err(_) => {
                if last_heard.elapsed() > interval * 2 + std::time::Duration::from_secs(10) {
                    return Err(timed_out());
                }
                socket.send(Message::Ping(Default::default())).await.map_err(websocket_error)?;
                continue;
            }
        };
        last_heard = tokio::time::Instant::now();
        match message {
            Message::Text(text) => {
                if let Some(change) = state_change(&text) {
                    on_change(change);
                }
            }
            Message::Close { .. } => return Ok(()),
            _ => {}
        }
    }
}

/// A `StateChange` push message; responses and other messages are not.
fn state_change(text: &str) -> Option<StateChange> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    if value.get("@type").and_then(serde_json::Value::as_str) != Some("StateChange") {
        return None;
    }
    serde_json::from_value(value).ok()
}

fn websocket_error(error: reqwest_websocket::Error) -> Error {
    Error::Io(std::io::Error::other(format!("WebSocket: {error}")))
}

fn timed_out() -> Error {
    Error::Io(std::io::Error::new(std::io::ErrorKind::TimedOut, "push connection timed out"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_events_split_across_chunks() {
        let mut parser = SseParser::default();
        assert!(parser.feed(b": ping\n\nevent: sta").is_empty());
        let events = parser.feed(b"te\r\ndata: {\"changed\":\ndata: {}}\r\n\r\nid: 1\ndata: x\n\n");
        assert_eq!(
            events,
            [
                SseEvent { event: "state".into(), data: "{\"changed\":\n{}}".into() },
                SseEvent { event: "message".into(), data: "x".into() }
            ]
        );
    }

    #[test]
    fn reads_state_changes() {
        let change: StateChange =
            serde_json::from_str(r#"{"@type":"StateChange","changed":{"c":{"Email":"s1","Mailbox":"s2"}}}"#).unwrap();
        assert!(change.touches("c", &["Email"]));
        assert!(!change.touches("c", &["Thread"]));
        assert!(!change.touches("x", &["Email"]));
    }

    #[test]
    fn only_state_changes_count_on_the_websocket() {
        let change = state_change(r#"{"@type":"StateChange","changed":{"c":{"Email":"s1"}}}"#).unwrap();
        assert!(change.touches("c", &["Email"]));
        assert!(state_change(r#"{"@type":"Response","methodResponses":[]}"#).is_none());
        assert!(state_change("kein json").is_none());
    }

    /// Push stays open although pings are further apart than a server may
    /// otherwise be silent.
    #[tokio::test]
    async fn the_event_source_outlasts_the_limit_of_other_requests() {
        use crate::http::{HttpOptions, client_within};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

        let silence = std::time::Duration::from_millis(200);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let events = format!("http://{}/events", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            assert!(stream.read(&mut [0; 4096]).await.unwrap() > 0);
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n").await.unwrap();
            for number in 1..=2 {
                tokio::time::sleep(silence * 3).await;
                let event = format!("event: state\ndata: {{\"changed\":{{\"c\":{{\"Email\":\"s{number}\"}}}}}}\n\n");
                stream.write_all(event.as_bytes()).await.unwrap();
            }
        });
        let server = MockServer::start().await;
        let session = serde_json::json!({
            "capabilities": {}, "accounts": {"c": {"name": "c"}}, "apiUrl": "/jmap/", "eventSourceUrl": events
        });
        Mock::given(path("/session"))
            .respond_with(ResponseTemplate::new(200).set_body_json(session))
            .mount(&server)
            .await;
        let http = client_within(&HttpOptions::default(), silence).unwrap();
        let url = url::Url::parse(&format!("{}/session", server.uri())).unwrap();
        let client = JmapClient::connect(http, &url, crate::jmap::Credentials::Bearer("t".into())).await.unwrap();
        let mut states = Vec::new();
        client.listen(|change| states.push(change.changed["c"]["Email"].clone())).await.unwrap();
        assert_eq!(states, ["s1", "s2"]);
    }
}
