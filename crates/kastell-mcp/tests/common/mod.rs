//! Runs the MCP server in-process and talks to it as a real MCP client.

#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use kastell_core::service::Kastell;
use kastell_mcp::KastellMcp;
use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};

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
