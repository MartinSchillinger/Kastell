//! Sending over SMTP submission (RFC 6409), with the account's IMAP
//! credentials.

use std::time::Duration;

use mail_send::smtp::message::Message;
use mail_send::{Credentials, SmtpClientBuilder};
use tokio_rustls::TlsConnector;

use super::connection::{ImapAuth, ImapConfig, tls_config};
use crate::account::Security;
use crate::{Error, Result};

/// How long connecting, signing in and each command may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Signs in to the SMTP server once, to check the settings.
pub async fn check(config: &ImapConfig) -> Result<()> {
    let connector = TlsConnector::from(tls_config(config.accept_invalid_certs)?);
    let credentials = match &config.smtp_auth {
        ImapAuth::Password(password) => Credentials::new(config.smtp_username.clone(), password.clone()),
        ImapAuth::Bearer(token) => Credentials::new_xoauth2(config.smtp_username.clone(), token.clone()),
    };
    let smtp = &config.smtp;
    let client = SmtpClientBuilder::new_with_tls_connector(smtp.host.clone(), smtp.port, connector)
        .implicit_tls(smtp.security == Security::Tls)
        .helo_host("[127.0.0.1]")
        .credentials(credentials)
        .timeout(TIMEOUT)
        .connect()
        .await
        .map_err(smtp_error)?;
    client.quit().await.ok();
    Ok(())
}

/// Hands a whole message to the account's SMTP server. `recipients` are
/// the envelope recipients, Bcc included.
pub async fn submit(config: &ImapConfig, from: &str, recipients: &[String], raw: &[u8]) -> Result<()> {
    if recipients.is_empty() {
        return Err(Error::Smtp("a message needs at least one recipient".into()));
    }
    let connector = TlsConnector::from(tls_config(config.accept_invalid_certs)?);
    let credentials = match &config.smtp_auth {
        ImapAuth::Password(password) => Credentials::new(config.smtp_username.clone(), password.clone()),
        ImapAuth::Bearer(token) => Credentials::new_xoauth2(config.smtp_username.clone(), token.clone()),
    };
    let smtp = &config.smtp;
    // The greeting names no machine: the default would be the host name.
    let mut client = SmtpClientBuilder::new_with_tls_connector(smtp.host.clone(), smtp.port, connector)
        .implicit_tls(smtp.security == Security::Tls)
        .helo_host("[127.0.0.1]")
        .credentials(credentials)
        .timeout(TIMEOUT)
        .connect()
        .await
        .map_err(smtp_error)?;
    let message = Message::new(from, recipients.iter().map(String::as_str), raw);
    client.send(message).await.map_err(smtp_error)?;
    client.quit().await.ok();
    Ok(())
}

fn smtp_error(error: mail_send::Error) -> Error {
    match error {
        mail_send::Error::AuthenticationFailed(_) => Error::Unauthorized,
        mail_send::Error::Io(error) => Error::Io(error),
        mail_send::Error::UnexpectedReply(reply) => Error::Smtp(format!("{} {}", reply.code(), reply.message())),
        other => Error::Smtp(other.to_string()),
    }
}
