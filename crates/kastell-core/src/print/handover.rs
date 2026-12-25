//! Hands a page to the web browser without writing it to a file.
//!
//! The page waits at an address on this computer (`127.0.0.1`) nobody can
//! guess, and is given away once: opening the address again, from the
//! history or after a restart of the browser, finds nothing. The browser is
//! told not to keep a copy.
//!
//! On Linux other users of the computer can see the command that starts the
//! browser, and with it the address. So there the page only goes to programs
//! of the same user.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use url::Url;

use super::Page;
use crate::Result;

/// How long a connection may do nothing.
const IDLE: Duration = Duration::from_secs(10);

/// More than the head of any request a browser sends here.
const MAX_HEAD: usize = 32 * 1024;

const NOT_FOUND: &[u8] = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

/// What became of a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The browser has it.
    HandedOver,
    /// No browser came for it in time.
    NotFetched,
}

/// A page that waits for the browser.
pub struct Handover {
    listener: TcpListener,
    url: Url,
    offer: Arc<Offer>,
}

struct Offer {
    path: String,
    page: Page,
    /// Someone has the page or is getting it.
    taken: AtomicBool,
}

impl Handover {
    pub async fn new(page: Page) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let secret: [u8; 32] = rand::random();
        let path = format!("/{}", data_encoding::BASE64URL_NOPAD.encode(&secret));
        let url = Url::parse(&format!("http://{}{path}", listener.local_addr()?))?;
        Ok(Self { listener, url, offer: Arc::new(Offer { path, page, taken: AtomicBool::new(false) }) })
    }

    /// The address to open in the browser.
    pub fn url(&self) -> &Url {
        &self.url
    }

    /// Waits until a browser has fetched the page, at most for `limit`.
    pub async fn wait(self, limit: Duration) -> Result<Outcome> {
        // Browsers open connections ahead that they may never use, so one
        // that says nothing must not hold up the others.
        let mut connections = JoinSet::new();
        let serve = async {
            loop {
                tokio::select! {
                    accepted = self.listener.accept() => {
                        let (stream, peer) = accepted?;
                        connections.spawn(answer(stream, peer, self.offer.clone()));
                    }
                    Some(done) = connections.join_next() => {
                        if done.unwrap_or(false) {
                            return Ok(Outcome::HandedOver);
                        }
                    }
                }
            }
        };
        // A browser that is fetching the page when the time is up may finish.
        let mut serve = std::pin::pin!(serve);
        loop {
            match tokio::time::timeout(limit, &mut serve).await {
                Ok(outcome) => return outcome,
                Err(_) if self.offer.taken.load(Ordering::Acquire) => {}
                Err(_) => return Ok(Outcome::NotFetched),
            }
        }
    }
}

/// Answers one connection; true if it got the page.
async fn answer(mut stream: TcpStream, peer: SocketAddr, offer: Arc<Offer>) -> bool {
    let Some(target) = read_target(&mut stream).await else { return false };
    let wanted = target == offer.path && !is_other_user(peer, &stream);
    if !wanted || offer.taken.swap(true, Ordering::AcqRel) {
        // Such as /favicon.ico.
        send(&mut stream, NOT_FOUND).await.ok();
        return false;
    }
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nContent-Security-Policy: {}\r\nReferrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\nCross-Origin-Opener-Policy: same-origin\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\nConnection: close\r\n\r\n",
        offer.page.html.len(),
        Page::policy()
    );
    let sent = async {
        send(&mut stream, head.as_bytes()).await?;
        send(&mut stream, offer.page.html.as_bytes()).await
    };
    match sent.await {
        Ok(()) => {
            // Closing at once could cut off what is still on its way.
            stream.shutdown().await.ok();
            let mut rest = [0; 512];
            while let Ok(Ok(1..)) = tokio::time::timeout(IDLE, stream.read(&mut rest)).await {}
            true
        }
        Err(error) => {
            tracing::warn!(%error, "the browser did not take the page to print");
            offer.taken.store(false, Ordering::Release);
            false
        }
    }
}

/// The path a connection asks for.
async fn read_target(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut chunk = [0; 4096];
    while !head.windows(4).any(|end| end == b"\r\n\r\n") {
        match tokio::time::timeout(IDLE, stream.read(&mut chunk)).await {
            Ok(Ok(read @ 1..)) if head.len() < MAX_HEAD => head.extend_from_slice(&chunk[..read]),
            _ => return None,
        }
    }
    let head = String::from_utf8_lossy(&head);
    let mut words = head.split_whitespace();
    (words.next() == Some("GET")).then(|| words.next().map(str::to_owned)).flatten()
}

/// Sends everything, as long as it moves on.
async fn send(stream: &mut TcpStream, bytes: &[u8]) -> std::io::Result<()> {
    for chunk in bytes.chunks(64 * 1024) {
        tokio::time::timeout(IDLE, stream.write_all(chunk)).await??;
    }
    Ok(())
}

/// Whether the program at the other end belongs to another user.
#[cfg(target_os = "linux")]
fn is_other_user(peer: SocketAddr, stream: &TcpStream) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let Ok(local) = stream.local_addr() else { return true };
    let me = std::fs::metadata("/proc/self").map(|data| data.uid());
    let owner = ["/proc/net/tcp", "/proc/net/tcp6"]
        .iter()
        .filter_map(|table| std::fs::read_to_string(table).ok())
        .find_map(|table| owner_of(&table, peer.port(), local.port()));
    // Where the system does not tell, the secret in the address has to do.
    matches!((me, owner), (Ok(me), Some(owner)) if me != owner)
}

#[cfg(not(target_os = "linux"))]
fn is_other_user(_peer: SocketAddr, _stream: &TcpStream) -> bool {
    false
}

/// The user id in the kernel's table of connections for the one from
/// `from` to `to`, both ports of 127.0.0.1.
#[cfg(any(target_os = "linux", test))]
fn owner_of(table: &str, from: u16, to: u16) -> Option<u32> {
    // The last word also ends the IPv6 form, ::ffff:127.0.0.1.
    let localhost = format!("{:08X}", u32::from_ne_bytes([127, 0, 0, 1]));
    let is = |address: &str, port: u16| address.ends_with(&format!("{localhost}:{port:04X}"));
    table.lines().find_map(|line| {
        let mut fields = line.split_whitespace().skip(1);
        let (local, remote) = (fields.next()?, fields.next()?);
        // Then state, queues, timer and retransmissions.
        (is(local, from) && is(remote, to)).then(|| fields.nth(4)?.parse().ok()).flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Page {
        Page { html: "<p>Grüße</p>".repeat(50_000) }
    }

    async fn status(url: &Url) -> Option<u16> {
        reqwest::get(url.clone()).await.ok().map(|response| response.status().as_u16())
    }

    #[tokio::test]
    async fn gives_the_page_away_once() {
        let handover = Handover::new(page()).await.unwrap();
        let url = handover.url().clone();
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        let waiting = tokio::spawn(handover.wait(Duration::from_secs(20)));
        // A connection made ahead that says nothing.
        let _silent = TcpStream::connect(("127.0.0.1", url.port().unwrap())).await.unwrap();
        for other in ["/", "/favicon.ico"] {
            assert_eq!(status(&url.join(other).unwrap()).await, Some(404), "{other}");
        }
        let response = reqwest::get(url.clone()).await.unwrap();
        let header = |name: &str| response.headers()[name].to_str().unwrap().to_owned();
        assert_eq!(header("cache-control"), "no-store");
        assert_eq!(header("content-security-policy"), Page::policy());
        assert_eq!(response.text().await.unwrap(), page().html);
        assert_eq!(waiting.await.unwrap().unwrap(), Outcome::HandedOver);
        assert_eq!(status(&url).await, None, "gone");
    }

    #[tokio::test]
    async fn stops_waiting_for_a_browser_that_never_comes() {
        let handover = Handover::new(page()).await.unwrap();
        let url = handover.url().clone();
        let _silent = TcpStream::connect(("127.0.0.1", url.port().unwrap())).await.unwrap();
        assert_eq!(handover.wait(Duration::from_millis(50)).await.unwrap(), Outcome::NotFetched);
        assert_eq!(status(&url).await, None, "gone");
    }

    #[tokio::test]
    async fn a_browser_that_gives_up_may_try_again() {
        // Too much to fit into the buffers of a connection nobody reads.
        let page = Page { html: "x".repeat(64 * 1024 * 1024) };
        let handover = Handover::new(page).await.unwrap();
        let url = handover.url().clone();
        let waiting = tokio::spawn(handover.wait(Duration::from_secs(60)));
        let mut first = TcpStream::connect(("127.0.0.1", url.port().unwrap())).await.unwrap();
        first.write_all(format!("GET {} HTTP/1.1\r\n\r\n", url.path()).as_bytes()).await.unwrap();
        first.read_exact(&mut [0; 100]).await.unwrap();
        assert_eq!(status(&url).await, Some(404), "one at a time");
        drop(first);
        let mut tries = 0;
        let whole = loop {
            let response = reqwest::get(url.clone()).await.unwrap();
            if response.status() == 200 {
                break response.bytes().await.unwrap();
            }
            tries += 1;
            assert!(tries < 100, "the page never came back");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(whole.len(), 64 * 1024 * 1024);
        assert_eq!(waiting.await.unwrap().unwrap(), Outcome::HandedOver);
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn finds_who_a_connection_belongs_to() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1F90 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1000        0 111 1
   1: 0100007F:C350 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1001        0 222 1
   2: 0000000000000000FFFF00000100007F:C351 0000000000000000FFFF00000100007F:1F90 01 00000000:00000000 00:00000000 00000000  1002 0 3 1";
        assert_eq!(owner_of(table, 50000, 8080), Some(1001));
        assert_eq!(owner_of(table, 50001, 8080), Some(1002));
        assert_eq!(owner_of(table, 50002, 8080), None);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn knows_its_own_user() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let _browser = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (stream, peer) = listener.accept().await.unwrap();
        assert!(!is_other_user(peer, &stream));
        let table = std::fs::read_to_string("/proc/net/tcp").unwrap();
        assert!(owner_of(&table, peer.port(), stream.local_addr().unwrap().port()).is_some(), "{table}");
    }
}
