//! Push notifications over the JMAP event source (RFC 8620, section 7.3).

use std::collections::BTreeMap;

use serde::Deserialize;

use super::JmapClient;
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

impl JmapClient {
    /// Listens for state changes until the connection closes or fails.
    pub async fn listen(&self, mut on_change: impl FnMut(StateChange)) -> Result<()> {
        let template = &self.session().event_source_url;
        if template.is_empty() {
            return Err(Error::MissingCapability("eventSourceUrl".into()));
        }
        let url =
            template.replace("{types}", "*").replace("{closeafter}", "no").replace("{ping}", &PING_SECS.to_string());
        let url = self.resolve(&url)?;
        let request = self.http().get(url.clone()).header("Accept", "text/event-stream");
        let mut response = self.credentials().apply(request).send().await?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        if !status.is_success() {
            return Err(Error::HttpStatus { status: status.as_u16(), url: url.to_string() });
        }
        let mut parser = SseParser::default();
        // A missed ping means the connection is dead.
        let timeout = std::time::Duration::from_secs(PING_SECS * 2 + 10);
        while let Some(chunk) = tokio::time::timeout(timeout, response.chunk())
            .await
            .map_err(|_| Error::Io(std::io::Error::new(std::io::ErrorKind::TimedOut, "event source timed out")))??
        {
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
}
