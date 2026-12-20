//! Runs the MCP server in-process and talks to it as a real MCP client.

#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use kastell_core::account::{Account, EmailAddress};
use kastell_core::http::{self, HttpOptions};
use kastell_core::mcp::Action;
use kastell_core::secrets::MemoryStore;
use kastell_core::service::Kastell;
use kastell_core::store::Store;
use kastell_mcp::KastellMcp;
use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};
use url::Url;

pub struct Session {
    pub client: RunningService<RoleClient, ()>,
}

/// What a tool returned: its structured result, or the error text.
pub type Outcome = Result<Value, String>;

impl Session {
    pub async fn start(core: Arc<Kastell>, confirm_timeout: Duration) -> Self {
        let (server_io, client_io) = tokio::io::duplex(64 * 1024);
        let server = KastellMcp::with_confirm_timeout(core, confirm_timeout);
        tokio::spawn(async move {
            if let Ok(service) = server.serve(server_io).await {
                let _ = service.waiting().await;
            }
        });
        Self { client: ().serve(client_io).await.expect("MCP handshake") }
    }

    pub async fn call(&self, tool: &str, arguments: Value) -> Outcome {
        let Value::Object(arguments) = arguments else { panic!("arguments must be an object") };
        let params = CallToolRequestParams::new(tool.to_owned()).with_arguments(arguments);
        let result = self.client.call_tool(params).await.expect("tool call reaches the server");
        let as_json = serde_json::to_value(&result).unwrap();
        if result.is_error == Some(true) {
            let text = as_json["content"][0]["text"].as_str().unwrap_or_default().to_owned();
            return Err(text);
        }
        Ok(result.structured_content.unwrap_or(json!(null)))
    }
}

/// Another user of the test server, with the same password.
pub async fn signed_in_as(email: &str) -> (Kastell, Account) {
    let url = std::env::var("KASTELL_TEST_JMAP_URL").expect("KASTELL_TEST_JMAP_URL");
    let password = std::env::var("KASTELL_TEST_PASSWORD").expect("KASTELL_TEST_PASSWORD");
    let http = http::client(&HttpOptions { accept_invalid_certs: true }).unwrap();
    let core = Kastell::new(http, Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let account = core
        .add_password_account(
            EmailAddress::parse(email).unwrap(),
            Url::parse(&url).unwrap(),
            email.to_owned(),
            password,
        )
        .await
        .unwrap();
    (core, account)
}

/// Signs in to the Stalwart test server, or `None` (the test is skipped)
/// when its variables are not set.
pub async fn signed_in() -> Option<(Arc<Kastell>, Account)> {
    let get = |name| std::env::var(name).ok();
    let Some(url) = get("KASTELL_TEST_JMAP_URL") else {
        eprintln!("KASTELL_TEST_JMAP_URL not set, skipping Stalwart integration test");
        return None;
    };
    let email = get("KASTELL_TEST_EMAIL").expect("KASTELL_TEST_EMAIL");
    let password = get("KASTELL_TEST_PASSWORD").expect("KASTELL_TEST_PASSWORD");
    // The test server uses a self-signed certificate.
    let http = http::client(&HttpOptions { accept_invalid_certs: true }).unwrap();
    let core = Kastell::new(http, Store::open_in_memory().unwrap(), Arc::new(MemoryStore::default()));
    let account = core
        .add_password_account(EmailAddress::parse(&email).unwrap(), Url::parse(&url).unwrap(), email.clone(), password)
        .await
        .unwrap();
    Some((Arc::new(core), account))
}

pub fn tag() -> String {
    format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}

/// Plays the user in the Kastell window: waits for the next request and
/// answers it. Returns what was asked.
pub fn answer_next(core: &Arc<Kastell>, approve: bool) -> tokio::task::JoinHandle<Action> {
    let core = core.clone();
    tokio::spawn(async move {
        for _ in 0..100 {
            if let Some(request) = core.pending_mcp_requests().unwrap().into_iter().next() {
                assert!(core.decide_mcp_request(&request.id, approve).unwrap());
                return request.action;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("no confirmation request arrived");
    })
}

/// Searches until a message with the subject is found.
pub async fn find(session: &Session, account: &str, subject: &str) -> Value {
    for _ in 0..40 {
        let found = session.call("search", json!({ "account": account, "query": subject })).await.unwrap();
        let hit = found["messages"].as_array().unwrap().iter().find(|m| m["subject"] == subject).cloned();
        if let Some(message) = hit {
            return message;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("{subject:?} was not found");
}

pub fn subjects(listing: &Value) -> Vec<String> {
    listing["messages"].as_array().unwrap().iter().map(|m| m["subject"].as_str().unwrap().to_owned()).collect()
}
