//! A small IMAP server for tests: it keeps its folders in memory, so that a
//! test can change them behind Kastell's back and see what Kastell does to
//! them. It knows just the commands Kastell sends.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use base64::Engine;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

use super::convert::{message_id_of, parse_uid_set};
use crate::account::{Endpoint, ImapServers, Security};

#[derive(Debug, Clone)]
pub struct Mail {
    pub uid: u32,
    pub flags: BTreeSet<String>,
    pub raw: String,
}

#[derive(Debug, Default)]
pub struct Folder {
    pub uid_validity: u32,
    pub next_uid: u32,
    pub mails: Vec<Mail>,
}

impl Folder {
    pub fn new(uid_validity: u32) -> Self {
        Self { uid_validity, next_uid: 1, mails: Vec::new() }
    }

    pub fn push(&mut self, raw: String, flags: BTreeSet<String>) {
        self.mails.push(Mail { uid: self.next_uid, flags, raw });
        self.next_uid += 1;
    }

    /// Adds a message with this subject, outside any conversation if it has
    /// no `message_id`.
    pub fn add(&mut self, subject: &str, message_id: Option<&str>, flags: &[&str]) {
        let id = message_id.map(|id| format!("Message-ID: <{id}>\r\n")).unwrap_or_default();
        let raw = format!("From: ada@example.org\r\nSubject: {subject}\r\n{id}\r\nHello\r\n");
        self.push(raw, flags.iter().map(|f| (*f).to_owned()).collect());
    }

    /// Adds an answer with this line in its header, `References` or
    /// `In-Reply-To`.
    pub fn add_answer(&mut self, subject: &str, message_id: &str, answers: &str) {
        let raw = format!(
            "From: bea@example.org\r\nSubject: {subject}\r\nMessage-ID: <{message_id}>\r\n{answers}\r\n\r\nHi\r\n"
        );
        self.push(raw, BTreeSet::new());
    }

    /// The subjects of the messages in the folder; those marked as deleted
    /// come with a `*`.
    pub fn subjects(&self) -> Vec<String> {
        let subject = |mail: &Mail| {
            let line = mail.raw.lines().find_map(|l| l.strip_prefix("Subject: ")).unwrap_or_default();
            format!("{line}{}", if mail.flags.contains("\\Deleted") { "*" } else { "" })
        };
        self.mails.iter().map(subject).collect()
    }
}

#[derive(Debug, Default)]
pub struct State {
    capabilities: String,
    pub folders: BTreeMap<String, Folder>,
    /// The commands that change messages.
    pub changes: Vec<String>,
    /// All commands since the test last emptied the list.
    pub commands: Vec<String>,
    pub subscribed: BTreeSet<String>,
    /// What clients signed in with instead of a password.
    pub tokens: Vec<String>,
    /// SEARCH finds nothing by message ids, as on Stalwart.
    pub ignores_headers: bool,
}

pub struct TestServer {
    port: u16,
    state: Arc<Mutex<State>>,
}

impl TestServer {
    /// Starts a server with the usual empty folders and these extensions.
    pub async fn start(extensions: &str) -> Self {
        let folders = ["INBOX", "Archive", "Drafts", "Sent", "Trash", "Junk"];
        let state = Arc::new(Mutex::new(State {
            capabilities: format!("IMAP4rev1 {extensions}"),
            folders: folders.map(|name| (name.to_owned(), Folder::new(1))).into(),
            ..State::default()
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (acceptor, shared) = (acceptor(), state.clone());
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                // A connection may end at any time.
                tokio::spawn(serve(tcp, acceptor.clone(), shared.clone()));
            }
        });
        Self { port, state }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Changes a folder, as another mail program would.
    pub fn change<T>(&self, folder: &str, change: impl FnOnce(&mut Folder) -> T) -> T {
        change(self.state().folders.get_mut(folder).unwrap())
    }

    pub fn subjects(&self, folder: &str) -> Vec<String> {
        self.change(folder, |folder| folder.subjects())
    }

    pub fn servers(&self) -> ImapServers {
        let endpoint = || Endpoint { host: "127.0.0.1".into(), port: self.port, security: Security::Tls };
        ImapServers { imap: endpoint(), smtp: endpoint() }
    }
}

pub fn acceptor() -> TlsAcceptor {
    let p12 = include_bytes!("../../crypto/testdata/alice.p12");
    let password = crate::crypto::test_password("alice");
    let store = p12_keystore::KeyStore::from_pkcs12(p12, &password, p12_keystore::Pkcs12ImportPolicy::Relaxed).unwrap();
    let (_, chain) = store.private_key_chain().unwrap();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(chain.key().as_der().to_vec()).into();
    let certificates = chain.certs().iter().map(|c| c.as_der().to_vec().into()).collect();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(certificates, key)
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

async fn serve(tcp: TcpStream, acceptor: TlsAcceptor, state: Arc<Mutex<State>>) -> std::io::Result<()> {
    let mut stream = BufReader::new(acceptor.accept(tcp).await?);
    stream.write_all(b"* OK ready\r\n").await?;
    let mut selected = String::new();
    loop {
        stream.flush().await?;
        let mut line = String::new();
        if stream.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        let line = line.trim_end();
        if line.contains(" AUTHENTICATE ") {
            // The client sends its token after the server asked for it.
            stream.write_all(b"+ \r\n").await?;
            stream.flush().await?;
            let mut token = String::new();
            stream.read_line(&mut token).await?;
            let token = base64::engine::general_purpose::STANDARD.decode(token.trim_end()).unwrap();
            state.lock().unwrap().tokens.push(String::from_utf8(token).unwrap());
        }
        let (tag, command) = line.split_once(' ').unwrap_or((line, ""));
        // APPEND sends the message after the server agreed.
        let mut literal = String::new();
        if let Some(size) = command.strip_suffix('}').and_then(|c| c.rsplit_once('{')).map(|(_, n)| n) {
            stream.write_all(b"+ go on\r\n").await?;
            stream.flush().await?;
            let mut data = vec![0; size.trim_end_matches('+').parse().unwrap()];
            stream.read_exact(&mut data).await?;
            stream.read_line(&mut String::new()).await?;
            literal = String::from_utf8(data).unwrap();
        }
        let answer = state.lock().unwrap().answer(command, &literal, &mut selected);
        let answer = match answer {
            Some(lines) => format!("{lines}{tag} OK done\r\n"),
            None => format!("{tag} NO not possible\r\n"),
        };
        stream.write_all(answer.as_bytes()).await?;
    }
}

/// The first quoted or bare word of a command's arguments, and the rest.
fn word(arguments: &str) -> (&str, &str) {
    match arguments.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"').map(|(word, rest)| (word, rest.trim_start())).unwrap(),
        None => arguments.split_once(' ').unwrap_or((arguments, "")),
    }
}

/// The flags in `(\Seen \Draft)`.
fn flags(list: &str) -> BTreeSet<String> {
    let inner = list.split_once('(').map_or(list, |(_, rest)| rest);
    inner.split(')').next().unwrap().split_whitespace().map(str::to_owned).collect()
}

impl State {
    /// The untagged answers to a command, or `None` to refuse it.
    fn answer(&mut self, command: &str, literal: &str, selected: &mut String) -> Option<String> {
        let command = command.strip_prefix("UID ").unwrap_or(command);
        let (name, arguments) = command.split_once(' ').unwrap_or((command, ""));
        self.commands.push(command.to_owned());
        if matches!(name, "STORE" | "COPY" | "MOVE" | "EXPUNGE") {
            self.changes.push(command.to_owned());
        }
        match name {
            "CAPABILITY" => Some(format!("* CAPABILITY {}\r\n", self.capabilities)),
            "LIST" => Some(self.folders.keys().map(|name| list_line(name)).collect()),
            "LSUB" => Some(self.subscribed.iter().map(|name| format!("* LSUB () \"/\" \"{name}\"\r\n")).collect()),
            "SUBSCRIBE" => {
                self.subscribed.insert(word(arguments).0.to_owned());
                Some(String::new())
            }
            "UNSUBSCRIBE" => {
                self.subscribed.remove(word(arguments).0);
                Some(String::new())
            }
            "RENAME" => {
                let (from, rest) = word(arguments);
                let to = word(rest).0;
                if self.folders.contains_key(to) || !self.folders.contains_key(from) {
                    return None;
                }
                let inside = format!("{from}/");
                let names: Vec<String> =
                    self.folders.keys().filter(|n| *n == from || n.starts_with(&inside)).cloned().collect();
                for name in names {
                    let folder = self.folders.remove(&name).unwrap();
                    self.folders.insert(format!("{to}{}", &name[from.len()..]), folder);
                }
                Some(String::new())
            }
            "SELECT" => {
                let folder = self.folders.get(word(arguments).0)?;
                *selected = word(arguments).0.to_owned();
                let (count, validity) = (folder.mails.len(), folder.uid_validity);
                Some(format!("* {count} EXISTS\r\n* OK [UIDVALIDITY {validity}] ids\r\n"))
            }
            "STATUS" => {
                let (name, _) = word(arguments);
                let folder = self.folders.get(name)?;
                let unseen = folder.mails.iter().filter(|m| !m.flags.contains("\\Seen")).count();
                Some(format!(
                    "* STATUS \"{name}\" (MESSAGES {} UNSEEN {unseen} UIDNEXT {} UIDVALIDITY {})\r\n",
                    folder.mails.len(),
                    folder.next_uid,
                    folder.uid_validity
                ))
            }
            "APPEND" => {
                let (name, rest) = word(arguments);
                self.folders.get_mut(name)?.push(literal.to_owned(), flags(rest));
                Some(String::new())
            }
            "SEARCH" => {
                let headers = !self.ignores_headers;
                let found = self.folders.get(selected)?.mails.iter().filter(|m| matches(m, arguments, headers));
                let uids: String = found.map(|m| format!(" {}", m.uid)).collect();
                Some(format!("* SEARCH{uids}\r\n"))
            }
            "FETCH" => {
                let (uids, query) = word(arguments);
                let mails = &self.folders.get(selected)?.mails;
                let last = mails.last().map_or(0, |m| m.uid);
                let uids = match uids.strip_suffix(":*") {
                    None if uids == "*" => vec![last],
                    // "n:*" also names the last message if n is past it.
                    Some(from) => (from.parse::<u32>().unwrap().min(last)..=last).collect(),
                    None => parse_uid_set(uids),
                };
                let wanted = mails.iter().enumerate().filter(|(_, m)| uids.contains(&m.uid));
                if query.contains("X-GM-LABELS") {
                    let line = |(position, mail): (usize, &Mail)| {
                        format!("* {} FETCH (UID {} X-GM-LABELS ({}))\r\n", position + 1, mail.uid, self.labels(mail))
                    };
                    return Some(wanted.map(line).collect());
                }
                Some(wanted.map(|(position, mail)| fetch_line(position + 1, mail, query)).collect())
            }
            "STORE" => {
                let (uids, change) = word(arguments);
                let uids = parse_uid_set(uids);
                for mail in self.folders.get_mut(selected)?.mails.iter_mut().filter(|m| uids.contains(&m.uid)) {
                    for flag in flags(change) {
                        if change.starts_with('+') {
                            mail.flags.insert(flag)
                        } else {
                            mail.flags.remove(&flag)
                        };
                    }
                }
                Some(String::new())
            }
            "COPY" | "MOVE" => {
                let (uids, to) = word(arguments);
                let uids = parse_uid_set(uids);
                let folder = self.folders.get_mut(selected)?;
                let copied: Vec<Mail> = folder.mails.iter().filter(|m| uids.contains(&m.uid)).cloned().collect();
                if name == "MOVE" {
                    folder.mails.retain(|m| !uids.contains(&m.uid));
                }
                let target = self.folders.get_mut(word(to).0)?;
                copied.into_iter().for_each(|mail| target.push(mail.raw, mail.flags));
                Some(String::new())
            }
            "EXPUNGE" => {
                let uids = (!arguments.is_empty()).then(|| parse_uid_set(arguments));
                let named = |m: &Mail| uids.as_ref().is_none_or(|uids| uids.contains(&m.uid));
                self.folders.get_mut(selected)?.mails.retain(|m| !(m.flags.contains("\\Deleted") && named(m)));
                Some(String::new())
            }
            _ => Some(String::new()),
        }
    }

    /// Gmail's labels of a message in "All Mail": the other folders that
    /// have it too.
    fn labels(&self, mail: &Mail) -> String {
        let folders = self.folders.iter().filter(|(_, folder)| folder.mails.iter().any(|m| m.raw == mail.raw));
        let labels = folders.filter_map(|(name, _)| match name.as_str() {
            "All Mail" => None,
            "INBOX" => Some("\"\\\\Inbox\"".to_owned()),
            "Sent" => Some("\"\\\\Sent\"".to_owned()),
            other => Some(format!("\"{other}\"")),
        });
        labels.collect::<Vec<_>>().join(" ")
    }
}

fn list_line(name: &str) -> String {
    let role = match name {
        "Archive" | "Drafts" | "Sent" | "Trash" | "Junk" => format!("\\{name}"),
        "All Mail" => "\\All".to_owned(),
        _ => String::new(),
    };
    format!("* LIST ({role}) \"/\" \"{name}\"\r\n")
}

/// Whether a message meets all search criteria. `headers` tells whether
/// the server looks into the header fields.
fn matches(mail: &Mail, mut criteria: &str, headers: bool) -> bool {
    let mut met = true;
    while !criteria.is_empty() {
        let (meets, rest) = meets_next(mail, criteria, headers);
        met &= meets;
        criteria = rest;
    }
    met
}

/// Whether a message meets the first of the criteria, and the others.
fn meets_next<'a>(mail: &Mail, criteria: &'a str, headers: bool) -> (bool, &'a str) {
    let has = |flag: &str| mail.flags.contains(flag);
    let (key, rest) = word(criteria);
    // A bare word at the end comes back without a rest.
    let rest = if key.len() == criteria.len() { "" } else { rest };
    match key {
        "ALL" => (true, rest),
        "UNDELETED" => (!has("\\Deleted"), rest),
        "UNSEEN" => (!has("\\Seen"), rest),
        "UID" => {
            let (uids, rest) = word(rest);
            (parse_uid_set(uids).contains(&mail.uid), rest)
        }
        "OR" => {
            let (first, rest) = meets_next(mail, rest, headers);
            let (second, rest) = meets_next(mail, rest, headers);
            (first || second, rest)
        }
        "HEADER" => {
            let (field, rest) = word(rest);
            let (value, rest) = word(rest);
            let header = mail.raw.split_once("\r\n\r\n").unwrap().0;
            let found = header
                .lines()
                .filter_map(|line| line.split_once(": "))
                .any(|(name, content)| name.eq_ignore_ascii_case(field) && content.contains(value));
            (headers && found, rest)
        }
        "TEXT" => {
            let (text, rest) = word(rest);
            (mail.raw.contains(text), rest)
        }
        "X-GM-RAW" => {
            let (query, rest) = word(rest);
            let id = message_id_of(mail.raw.as_bytes());
            (id.is_some() && query.strip_prefix("rfc822msgid:") == id.as_deref(), rest)
        }
        other => panic!("the test server does not know the search key {other}"),
    }
}

fn fetch_line(position: usize, mail: &Mail, query: &str) -> String {
    let (header, text) = mail.raw.split_once("\r\n\r\n").unwrap();
    let header = format!("{header}\r\n\r\n");
    let flags = mail.flags.iter().cloned().collect::<Vec<_>>().join(" ");
    let mut items = format!("UID {} FLAGS ({flags})", mail.uid);
    let mut part = |name: &str, content: &str| items.push_str(&format!(" {name} {{{}}}\r\n{content}", content.len()));
    if query.contains("BODY.PEEK[]") {
        part("BODY[]", &mail.raw);
    }
    if query.contains("HEADER.FIELDS") {
        part("BODY[HEADER.FIELDS (SUBJECT)]", &header);
    }
    if query.contains("BODY.PEEK[TEXT]") {
        part("BODY[TEXT]<0>", text);
    }
    if query.contains("RFC822.SIZE") {
        items.push_str(&format!(
            " RFC822.SIZE {} INTERNALDATE \"17-Dec-2026 10:00:{:02} +0000\"",
            mail.raw.len(),
            mail.uid
        ));
    }
    format!("* {position} FETCH ({items})\r\n")
}
