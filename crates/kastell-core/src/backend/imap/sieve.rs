//! A ManageSieve client (RFC 5804), for the filter rules and vacation
//! reply of IMAP accounts. Servers offer it on port 4190 with STARTTLS,
//! normally on the IMAP host and with the same credentials.

use base64::Engine;
use rustls_pki_types::ServerName;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use super::connection::{ImapAuth, ImapConfig, tls_config};
use crate::{Error, Result};

/// The ManageSieve port.
pub const PORT: u16 = 4190;

const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// One word of a response: an atom such as `OK`, or a string.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    Atom(String),
    Text(String),
}

impl Item {
    fn text(&self) -> &str {
        match self {
            Item::Atom(text) | Item::Text(text) => text,
        }
    }
}

/// How a command ended, with the server's explanation.
#[derive(Debug)]
struct Status {
    ok: bool,
    text: String,
}

/// A script on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub name: String,
    pub active: bool,
}

/// A signed-in ManageSieve connection.
pub struct Sieve<S> {
    stream: BufReader<S>,
    /// The Sieve extensions the server supports.
    pub extensions: Vec<String>,
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The longest line and the longest script read from a server. A script with
/// many thousand rules has a few megabytes.
const MAX_ANSWER: u64 = 16 * 1024 * 1024;

fn literal(text: &str) -> String {
    format!("{{{}+}}\r\n{text}", text.len())
}

fn sieve_error(text: impl Into<String>) -> Error {
    Error::Imap(format!("ManageSieve: {}", text.into()))
}

impl<S: AsyncRead + AsyncWrite + Unpin> Sieve<S> {
    pub(crate) fn new(stream: S) -> Self {
        Self { stream: BufReader::new(stream), extensions: Vec::new() }
    }

    /// Reads one line of a response, with any literals in it.
    async fn read_line(&mut self) -> Result<Vec<Item>> {
        let mut items = Vec::new();
        loop {
            let mut raw = Vec::new();
            let read = (&mut self.stream).take(MAX_ANSWER).read_until(b'\n', &mut raw).await? as u64;
            if read == MAX_ANSWER {
                return Err(sieve_error("the answer is too long"));
            }
            if read == 0 {
                return Err(sieve_error("the server closed the connection"));
            }
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end_matches(['\r', '\n']);
            let mut chars = line.char_indices().peekable();
            let mut literal_size = None;
            while let Some((start, c)) = chars.next() {
                match c {
                    ' ' => {}
                    '"' => {
                        let mut text = String::new();
                        while let Some((_, c)) = chars.next() {
                            match c {
                                '\\' => text.extend(chars.next().map(|(_, c)| c)),
                                '"' => break,
                                c => text.push(c),
                            }
                        }
                        items.push(Item::Text(text));
                    }
                    '{' => {
                        let end = line[start..].find('}').map(|e| start + e).unwrap_or(line.len());
                        let size = line[start + 1..end].trim_end_matches('+');
                        literal_size = Some(size.parse::<usize>().map_err(|_| sieve_error("bad literal"))?);
                        break;
                    }
                    '(' => {
                        let mut depth = 1;
                        let mut text = String::from("(");
                        for (_, c) in chars.by_ref() {
                            text.push(c);
                            depth += match c {
                                '(' => 1,
                                ')' => -1,
                                _ => 0,
                            };
                            if depth == 0 {
                                break;
                            }
                        }
                        items.push(Item::Atom(text));
                    }
                    c => {
                        let mut text = String::from(c);
                        while let Some((_, c)) = chars.next_if(|(_, c)| *c != ' ') {
                            text.push(c);
                        }
                        items.push(Item::Atom(text));
                    }
                }
            }
            let Some(size) = literal_size else { return Ok(items) };
            if size as u64 > MAX_ANSWER {
                return Err(sieve_error("the answer is too long"));
            }
            let mut data = vec![0; size];
            self.stream.read_exact(&mut data).await?;
            items.push(Item::Text(String::from_utf8_lossy(&data).into_owned()));
        }
    }

    /// Reads lines up to the closing OK, NO or BYE.
    async fn read_response(&mut self) -> Result<(Vec<Vec<Item>>, Status)> {
        let mut lines = Vec::new();
        loop {
            let line = tokio::time::timeout(TIMEOUT, self.read_line())
                .await
                .map_err(|_| sieve_error("the server did not answer"))??;
            match line.first() {
                Some(Item::Atom(word)) if matches!(word.to_ascii_uppercase().as_str(), "OK" | "NO" | "BYE") => {
                    let ok = word.eq_ignore_ascii_case("OK");
                    let text = line.iter().skip(1).map(Item::text).collect::<Vec<_>>().join(" ");
                    return Ok((lines, Status { ok, text }));
                }
                _ => lines.push(line),
            }
        }
    }

    async fn command(&mut self, command: &str) -> Result<(Vec<Vec<Item>>, Status)> {
        let stream = self.stream.get_mut();
        stream.write_all(command.as_bytes()).await?;
        stream.write_all(b"\r\n").await?;
        stream.flush().await?;
        self.read_response().await
    }

    /// Runs a command that must succeed.
    async fn expect_ok(&mut self, command: &str) -> Result<Vec<Vec<Item>>> {
        let (lines, status) = self.command(command).await?;
        if !status.ok {
            return Err(sieve_error(status.text));
        }
        Ok(lines)
    }

    /// Reads the capability lines the server sends on connect and after
    /// STARTTLS. Returns whether STARTTLS is offered.
    async fn read_capabilities(&mut self) -> Result<bool> {
        let (lines, status) = self.read_response().await?;
        if !status.ok {
            return Err(sieve_error(status.text));
        }
        let mut starttls = false;
        for line in lines {
            let key = line.first().map(Item::text).unwrap_or_default().to_ascii_uppercase();
            match key.as_str() {
                "STARTTLS" => starttls = true,
                "SIEVE" => {
                    self.extensions = line
                        .get(1)
                        .map(|i| i.text().split_whitespace().map(str::to_owned).collect())
                        .unwrap_or_default()
                }
                _ => {}
            }
        }
        Ok(starttls)
    }

    async fn authenticate(&mut self, username: &str, auth: &ImapAuth) -> Result<()> {
        let engine = base64::engine::general_purpose::STANDARD;
        let (mechanism, response) = match auth {
            ImapAuth::Password(password) => ("PLAIN", engine.encode(format!("\0{username}\0{password}"))),
            ImapAuth::Bearer(token) => {
                ("XOAUTH2", engine.encode(format!("user={username}\x01auth=Bearer {token}\x01\x01")))
            }
        };
        let (_, status) = self.command(&format!("AUTHENTICATE {} {}", quote(mechanism), quote(&response))).await?;
        if status.ok { Ok(()) } else { Err(Error::Unauthorized) }
    }

    pub async fn scripts(&mut self) -> Result<Vec<Script>> {
        let lines = self.expect_ok("LISTSCRIPTS").await?;
        Ok(lines
            .into_iter()
            .filter_map(|line| {
                let name = line.first()?.text().to_owned();
                let active = line.get(1).is_some_and(|i| i.text().eq_ignore_ascii_case("ACTIVE"));
                Some(Script { name, active })
            })
            .collect())
    }

    pub fn has_extension(&self, name: &str) -> bool {
        self.extensions.iter().any(|extension| extension.eq_ignore_ascii_case(name))
    }

    pub async fn script(&mut self, name: &str) -> Result<String> {
        let lines = self.expect_ok(&format!("GETSCRIPT {}", quote(name))).await?;
        Ok(lines.into_iter().flatten().map(|i| i.text().to_owned()).collect())
    }

    pub async fn put_script(&mut self, name: &str, text: &str) -> Result<()> {
        self.expect_ok(&format!("PUTSCRIPT {} {}", quote(name), literal(text))).await.map(drop)
    }

    /// Makes a script the active one; `None` switches all off.
    pub async fn set_active(&mut self, name: Option<&str>) -> Result<()> {
        self.expect_ok(&format!("SETACTIVE {}", quote(name.unwrap_or_default()))).await.map(drop)
    }

    pub async fn logout(mut self) {
        self.command("LOGOUT").await.ok();
    }
}

/// Connects to the ManageSieve server of an IMAP account (normally port
/// 4190 on the IMAP host), secures the connection with STARTTLS and signs in.
pub async fn connect(config: &ImapConfig) -> Result<Sieve<tokio_rustls::client::TlsStream<TcpStream>>> {
    let (host, port) = (&config.sieve.0, config.sieve.1);
    let tcp = tokio::time::timeout(TIMEOUT, TcpStream::connect((host.as_str(), port)))
        .await
        .map_err(|_| sieve_error(format!("{host}:{port} did not answer")))??;
    let mut plain = Sieve::new(tcp);
    if !plain.read_capabilities().await? {
        return Err(sieve_error("the server offers no STARTTLS"));
    }
    plain.expect_ok("STARTTLS").await?;
    let tcp = plain.stream.into_inner();
    let server_name = ServerName::try_from(host.clone()).map_err(|_| sieve_error(format!("invalid host {host}")))?;
    let tls = TlsConnector::from(tls_config(config.accept_invalid_certs)?).connect(server_name, tcp).await?;
    let mut sieve = Sieve::new(tls);
    sieve.read_capabilities().await?;
    sieve.authenticate(&config.username, &config.auth).await?;
    Ok(sieve)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_responses_with_literals() {
        let answer = "\"IMPLEMENTATION\" \"Test\"\r\n\"SIEVE\" \"fileinto vacation\"\r\n\"STARTTLS\"\r\nOK\r\n\
\"kastell\" ACTIVE\r\n\"other\"\r\nOK \"Listed.\"\r\n\
{11}\r\nkeep;\r\nstop\r\nOK\r\n\
NO (QUOTA/MAXSIZE) \"Too big\"\r\n";
        let (client, mut server) = tokio::io::duplex(4096);
        server.write_all(answer.as_bytes()).await.unwrap();
        let mut sieve = Sieve::new(client);
        assert!(sieve.read_capabilities().await.unwrap());
        assert_eq!(sieve.extensions, ["fileinto", "vacation"]);
        let scripts = sieve.scripts().await.unwrap();
        assert_eq!(
            scripts,
            [Script { name: "kastell".into(), active: true }, Script { name: "other".into(), active: false }]
        );
        assert_eq!(sieve.script("kastell").await.unwrap(), "keep;\r\nstop");
        let error = sieve.put_script("x", "keep;").await.unwrap_err();
        assert!(error.to_string().contains("Too big"), "{error}");

        let mut sent = vec![0; 200];
        let n = server.read(&mut sent).await.unwrap();
        let sent = String::from_utf8_lossy(&sent[..n]);
        assert!(sent.contains("GETSCRIPT \"kastell\"\r\n"));
        assert!(sent.contains("PUTSCRIPT \"x\" {5+}\r\nkeep;\r\n"), "{sent}");
    }
}
