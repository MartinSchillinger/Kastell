//! The `kastell-mcp` program speaks MCP on stdin and stdout.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

#[test]
fn answers_an_mcp_client_on_stdio() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_kastell-mcp"))
        .env("KASTELL_DB", dir.path().join("kastell.db"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut send = |message: Value| writeln!(stdin, "{message}").unwrap();
    let mut receive = || {
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };

    send(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }
    }));
    let init = receive();
    assert_eq!(init["result"]["serverInfo"]["name"], "kastell");
    send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));

    send(
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "list_accounts", "arguments": {} } }),
    );
    let listed = receive();
    assert_eq!(listed["result"]["structuredContent"], json!({ "accounts": [] }), "{listed}");

    drop(send);
    child.kill().ok();
    child.wait().unwrap();
}

#[test]
fn prints_its_version() {
    let output = Command::new(env!("CARGO_BIN_EXE_kastell-mcp")).arg("--version").output().unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("kastell-mcp "));
}
