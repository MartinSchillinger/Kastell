//! Sending over SMTP submission (RFC 6409), with the account's IMAP
//! credentials.

use std::time::Duration;

use mail_send::smtp::message::Message;
use mail_send::{Credentials, SmtpClientBuilder};
use tokio_rustls::TlsConnector;

use super::connection::{ImapAuth, ImapConfig, tls_config};
use crate::account::Security;
use crate::backend::DeliveryError;
use crate::{Error, Result};

/// How long connecting, signing in and each command may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Signs in to the SMTP server once, to check the settings.
pub async fn check(config: &ImapConfig) -> Result<()> {
    let client = connect(config)?.connect().await.map_err(smtp_error)?;
    client.quit().await.ok();
    Ok(())
}

fn connect(config: &ImapConfig) -> Result<SmtpClientBuilder<String>> {
    let connector = TlsConnector::from(tls_config(config.accept_invalid_certs)?);
    let credentials = match &config.smtp_auth {
        ImapAuth::Password(password) => Credentials::new(config.smtp_username.clone(), password.clone()),
        ImapAuth::Bearer(token) => Credentials::new_xoauth2(config.smtp_username.clone(), token.clone()),
    };
    let smtp = &config.smtp;
    // The greeting names no machine: the default would be the host name.
    Ok(SmtpClientBuilder::new_with_tls_connector(smtp.host.clone(), smtp.port, connector)
        .implicit_tls(smtp.security == Security::Tls)
        .helo_host("[127.0.0.1]")
        .credentials(credentials)
        .timeout(TIMEOUT))
}

/// Hands a whole message to the account's SMTP server. `recipients` are
/// the envelope recipients, Bcc included.
pub async fn submit(config: &ImapConfig, from: &str, recipients: &[String], raw: &[u8]) -> Result<(), DeliveryError> {
    if recipients.is_empty() {
        return Err(DeliveryError::Refused(Error::Smtp("a message needs at least one recipient".into())));
    }
    let client = connect(config).map_err(DeliveryError::Refused)?.connect().await;
    let mut client = client.map_err(|error| match broken(&error) {
        true => DeliveryError::NotReached(smtp_error(error)),
        false => DeliveryError::Refused(smtp_error(error)),
    })?;
    let message = Message::new(from, recipients.iter().map(String::as_str), raw);
    client.send(message).await.map_err(|error| match broken(&error) {
        true => DeliveryError::Unclear(smtp_error(error)),
        false => DeliveryError::Refused(smtp_error(error)),
    })?;
    client.quit().await.ok();
    Ok(())
}

/// Whether the connection failed, rather than the server saying no.
fn broken(error: &mail_send::Error) -> bool {
    matches!(error, mail_send::Error::Io(_) | mail_send::Error::Timeout | mail_send::Error::UnparseableReply)
}

fn smtp_error(error: mail_send::Error) -> Error {
    match error {
        mail_send::Error::AuthenticationFailed(_) => Error::Unauthorized,
        mail_send::Error::Io(error) => Error::Io(error),
        mail_send::Error::Timeout => Error::Io(std::io::ErrorKind::TimedOut.into()),
        mail_send::Error::UnexpectedReply(reply) => Error::Smtp(format!("{} {}", reply.code(), reply.message())),
        other => Error::Smtp(other.to_string()),
    }
}
