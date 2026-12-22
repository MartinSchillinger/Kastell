//! A connection that gives up on a server that stopped answering.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep};

/// How long a stream may go without any progress. Shared with the stream,
/// so that the limit can be raised while the server has nothing to say.
#[derive(Debug, Clone)]
pub struct Patience(Arc<AtomicU64>);

impl Patience {
    pub fn new(limit: Duration) -> Self {
        let patience = Self(Arc::default());
        patience.set(limit);
        patience
    }

    pub fn set(&self, limit: Duration) {
        self.0.store(u64::try_from(limit.as_millis()).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    fn get(&self) -> Duration {
        Duration::from_millis(self.0.load(Ordering::Relaxed))
    }
}

/// Fails a read or write that makes no progress for as long as its
/// [`Patience`] lasts. Every byte starts the wait anew, so that long
/// downloads take the time they need. Without this, a connection that died
/// silently (standby, a changed network) blocks its account until the
/// operating system gives up, which can take many minutes.
#[derive(Debug)]
pub struct PatientStream<S> {
    inner: S,
    patience: Patience,
    reading: Wait,
    writing: Wait,
}

impl<S> PatientStream<S> {
    pub fn new(inner: S, patience: Patience) -> Self {
        Self { inner, patience, reading: Wait::default(), writing: Wait::default() }
    }
}

/// The wait for one direction, while it is waiting.
#[derive(Debug, Default)]
struct Wait(Option<(Duration, Pin<Box<Sleep>>)>);

impl Wait {
    /// Called while there is no progress: ready once `limit` has passed.
    fn poll(&mut self, limit: Duration, cx: &mut Context<'_>) -> Poll<io::Error> {
        // A changed limit counts from now.
        if self.0.as_ref().is_none_or(|(current, _)| *current != limit) {
            self.0 = Some((limit, Box::pin(tokio::time::sleep_until(Instant::now() + limit))));
        }
        let (_, sleep) = self.0.as_mut().expect("set above");
        ready!(sleep.as_mut().poll(cx));
        self.0 = None;
        Poll::Ready(io::Error::new(io::ErrorKind::TimedOut, "the server stopped answering"))
    }

    fn reset(&mut self) {
        self.0 = None;
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for PatientStream<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if let Poll::Ready(result) = Pin::new(&mut this.inner).poll_read(cx, buf) {
            this.reading.reset();
            return Poll::Ready(result);
        }
        this.reading.poll(this.patience.get(), cx).map(Err)
    }
}

impl<S: Unpin> PatientStream<S> {
    /// Progress in sending also gives the answer its full time again.
    fn written<T>(&mut self, result: Poll<io::Result<T>>, cx: &mut Context<'_>) -> Poll<io::Result<T>> {
        if result.is_ready() {
            self.reading.reset();
            self.writing.reset();
            return result;
        }
        self.writing.poll(self.patience.get(), cx).map(Err)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PatientStream<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.inner).poll_write(cx, buf);
        self.written(result, cx)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.inner).poll_flush(cx);
        self.written(result, cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.inner).poll_shutdown(cx);
        self.written(result, cx)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[tokio::test(start_paused = true)]
    async fn gives_up_on_a_silent_server() {
        let (client, _server) = duplex(64);
        let mut client = PatientStream::new(client, Patience::new(MINUTE));
        let start = Instant::now();
        let error = client.read_u8().await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(start.elapsed().as_secs(), 60);
    }

    #[tokio::test(start_paused = true)]
    async fn waits_for_a_slow_server_that_keeps_sending() {
        let (client, mut server) = duplex(64);
        let mut client = PatientStream::new(client, Patience::new(MINUTE));
        tokio::spawn(async move {
            for byte in 0..10 {
                tokio::time::sleep(MINUTE / 2).await;
                server.write_u8(byte).await.unwrap();
            }
        });
        let mut data = Vec::new();
        client.read_to_end(&mut data).await.unwrap();
        assert_eq!(data.len(), 10, "five minutes, but never a minute without a byte");
    }

    #[tokio::test(start_paused = true)]
    async fn gives_up_when_nothing_can_be_sent() {
        let (client, _server) = duplex(4);
        let mut client = PatientStream::new(client, Patience::new(MINUTE));
        let error = client.write_all(b"more than fits").await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test(start_paused = true)]
    async fn the_limit_can_change_while_waiting() {
        let (client, _server) = duplex(64);
        let patience = Patience::new(MINUTE * 25);
        let mut client = PatientStream::new(client, patience.clone());
        let start = Instant::now();
        assert!(tokio::time::timeout(MINUTE, client.read_u8()).await.is_err(), "still waiting");
        patience.set(MINUTE);
        assert_eq!(client.read_u8().await.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(start.elapsed().as_secs(), 120);
    }
}
