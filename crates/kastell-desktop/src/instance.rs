//! One Kastell at a time. When Kastell is started again, for example by a
//! click on a `mailto:` link, the new process hands its arguments to the
//! running one and exits.
//!
//! The running Kastell listens on a local TCP port. The port and a random
//! token are written to a file in the data directory; a second process only
//! gets its arguments accepted with that token, so other local programs
//! cannot drive Kastell this way.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// The arguments of each later start, in the running Kastell.
pub type Requests = UnboundedReceiver<Vec<String>>;

/// Hands the requests to the main window, which takes them when it opens.
pub struct PendingRequests(pub Option<Requests>);

impl gpui_kit::Global for PendingRequests {}

const TIMEOUT: Duration = Duration::from_millis(500);

/// The file that names the running instance.
pub fn lock_path(data_dir: &Path) -> PathBuf {
    data_dir.join("instance")
}

/// The outcome of [`claim`].
pub enum Claim {
    /// This is the first Kastell: later starts arrive as requests. Keep the
    /// sender to add requests of your own, such as this start's arguments.
    First { sender: UnboundedSender<Vec<String>>, requests: Requests },
    /// A running Kastell took the arguments; this process can exit.
    Forwarded,
}

fn forward(lock: &Path, args: &[String]) -> Option<()> {
    let text = std::fs::read_to_string(lock).ok()?;
    let (port, token) = text.trim().split_once(' ')?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port.parse::<u16>().ok()?));
    let mut stream = TcpStream::connect_timeout(&address, TIMEOUT).ok()?;
    stream.set_read_timeout(Some(TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(TIMEOUT)).ok()?;
    let mut message = format!("{token}\n");
    for arg in args {
        // Arguments never contain line breaks that matter; drop them.
        message.push_str(&arg.replace(['\r', '\n'], " "));
        message.push('\n');
    }
    message.push('\n');
    stream.write_all(message.as_bytes()).ok()?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer).ok()?;
    (answer.trim() == "ok").then_some(())
}

fn serve(listener: TcpListener, token: String, sender: UnboundedSender<Vec<String>>) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        if stream.set_read_timeout(Some(TIMEOUT)).is_err() {
            continue;
        }
        let mut reader = BufReader::new(&stream);
        let mut lines = Vec::new();
        let mut line = String::new();
        while reader.read_line(&mut line).is_ok_and(|n| n > 0) {
            let text = line.trim_end_matches(['\r', '\n']).to_owned();
            line.clear();
            if text.is_empty() {
                break;
            }
            lines.push(text);
        }
        if lines.first() != Some(&token) {
            continue;
        }
        let _ = (&stream).write_all(b"ok\n");
        if sender.send(lines.split_off(1)).is_err() {
            return;
        }
    }
}

/// Hands `args` to a running Kastell, or becomes the running one.
pub fn claim(data_dir: &Path, args: &[String]) -> std::io::Result<Claim> {
    let lock = lock_path(data_dir);
    if forward(&lock, args).is_some() {
        return Ok(Claim::Forwarded);
    }
    std::fs::create_dir_all(data_dir)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let token: String = rand::random::<[u8; 16]>().iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(&lock, format!("{port} {token}"))?;
    let (sender, requests) = unbounded_channel();
    let thread_sender = sender.clone();
    std::thread::Builder::new().name("kastell-instance".into()).spawn(move || serve(listener, token, thread_sender))?;
    Ok(Claim::First { sender, requests })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_start_hands_over_its_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let Claim::First { mut requests, .. } = claim(dir.path(), &[]).unwrap() else { panic!("the first start runs") };
        let args = vec!["mailto:ada@example.org?subject=Hallo".to_owned(), "zweites".to_owned()];
        assert!(matches!(claim(dir.path(), &args).unwrap(), Claim::Forwarded));
        assert_eq!(requests.blocking_recv(), Some(args));
        // An empty start only brings the window to the front.
        assert!(matches!(claim(dir.path(), &[]).unwrap(), Claim::Forwarded));
        assert_eq!(requests.blocking_recv(), Some(Vec::new()));
    }

    #[test]
    fn a_wrong_token_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let Claim::First { mut requests, .. } = claim(dir.path(), &[]).unwrap() else { panic!() };
        let text = std::fs::read_to_string(lock_path(dir.path())).unwrap();
        let (port, _) = text.split_once(' ').unwrap();
        std::fs::write(lock_path(dir.path()), format!("{port} falsch")).unwrap();
        // The forward fails, so this start becomes a new first instance.
        assert!(matches!(claim(dir.path(), &["x".to_owned()]).unwrap(), Claim::First { .. }));
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn a_stale_file_does_not_block_the_start() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(lock_path(dir.path()), "1 abc").unwrap();
        assert!(matches!(claim(dir.path(), &[]).unwrap(), Claim::First { .. }));
    }
}
