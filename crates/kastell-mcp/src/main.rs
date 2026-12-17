//! `kastell-mcp`: Kastell's MCP server for AI assistants, over stdio.
//!
//! Assistants such as Claude Desktop start this program and talk to it on
//! standard input and output. It uses the same database and keychain as the
//! Kastell app, so it sees the accounts set up there.

use std::sync::Arc;

use kastell_core::http::{self, HttpOptions};
use kastell_core::secrets::KeychainStore;
use kastell_core::service::Kastell;
use kastell_core::store::{self, Store};
use kastell_mcp::KastellMcp;
use rmcp::ServiceExt;

#[tokio::main]
async fn main() {
    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!("kastell-mcp {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if let Err(error) = run().await {
        // Standard output belongs to the protocol; errors go to stderr.
        eprintln!("kastell-mcp: {error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let store = Store::open(&store::default_path())?;
    let core = Kastell::new(http::client(&HttpOptions::default())?, store, Arc::new(KeychainStore::new()));
    let service = KastellMcp::new(Arc::new(core)).serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
