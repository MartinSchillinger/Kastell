//! Shared HTTP client configuration.

use std::time::Duration;

use crate::Result;

/// Options for the HTTP client used by discovery, OAuth and JMAP.
#[derive(Debug, Clone, Default)]
pub struct HttpOptions {
    /// Accept self-signed or otherwise invalid TLS certificates.
    ///
    /// Only meant for local test servers. The desktop app never sets this.
    pub accept_invalid_certs: bool,
}

/// Builds the HTTP client with Kastell's defaults.
pub fn client(options: &HttpOptions) -> Result<reqwest::Client> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("Kastell/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .tls_danger_accept_invalid_certs(options.accept_invalid_certs)
        .build()?;
    Ok(client)
}
