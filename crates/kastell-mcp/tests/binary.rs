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

/// After an update, Kastell and several assistants may start at the same
/// moment and all find the old database.
#[test]
fn several_programs_can_update_the_database_at_once() {
    for _ in 0..5 {
        let dir = tempfile::tempdir().unwrap();
        let running: Vec<_> = (0..4)
            .map(|_| {
                Command::new(env!("CARGO_BIN_EXE_kastell-mcp"))
                    .env("KASTELL_DB", dir.path().join("kastell.db"))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for child in running {
            let output = child.wait_with_output().unwrap();
            // Without a client they end again, but not because of the database.
            let error = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(!error.contains("database"), "{error}");
        }
    }
}

/// An assistant still starts the old program after Kastell was updated.
#[test]
fn says_that_the_database_is_too_new() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kastell.db");
    rusqlite::Connection::open(&path).unwrap().pragma_update(None, "user_version", 9999).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kastell-mcp")).env("KASTELL_DB", &path).output().unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(error.contains("please update Kastell"), "{error}");
}
