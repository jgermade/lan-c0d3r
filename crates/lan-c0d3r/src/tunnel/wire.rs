//! The connection to the tunnel server, under russh.
//!
//! russh does not read while it writes. If the server stops reading for the
//! same reason, both wait for each other for good: a large download and a
//! large upload at once are enough. So what russh writes is always taken, and
//! sent by a task of its own.
//!
//! Something else has to bound what waits to be sent, then: `Backlog`, which
//! the visitors' connections ask before they write.

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf, ReadHalf, WriteHalf};
use tokio::sync::mpsc;

/// What may wait to be sent before the visitors' connections have to wait.
const MAX_BACKLOG: usize = 1024 * 1024;

/// What waits to be sent to the tunnel server.
#[derive(Clone, Debug, Default)]
pub struct Backlog(Arc<Mutex<State>>);

#[derive(Debug, Default)]
struct State {
    /// Given to russh, and not seen on the wire yet.
    given: usize,
    /// On the wire's queue.
    queued: usize,
    waiting: Vec<Waker>,
    /// The connection is over: nobody waits, and writing fails.
    over: bool,
}

impl State {
    fn has_room(&self) -> bool {
        self.over || self.given + self.queued < MAX_BACKLOG
    }

    fn wake(&mut self) {
        if self.has_room() {
            self.waiting.drain(..).for_each(Waker::wake);
        }
    }
}

impl Backlog {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Ready when there is room for more.
    pub fn poll_room(&self, context: &mut Context<'_>) -> Poll<()> {
        let mut state = self.state();
        if state.has_room() {
            return Poll::Ready(());
        }
        if !state
            .waiting
            .iter()
            .any(|waker| waker.will_wake(context.waker()))
        {
            state.waiting.push(context.waker().clone());
        }
        Poll::Pending
    }

    /// A connection gave `length` bytes to russh.
    pub fn give(&self, length: usize) {
        self.state().given += length;
    }

    /// russh wrote `length` bytes. It writes all it has at once, so nothing
    /// it was given is left; what a closed channel lost does not add up.
    fn queue(&self, length: usize) {
        let mut state = self.state();
        state.given = 0;
        state.queued += length;
        state.wake();
    }

    fn sent(&self, length: usize) {
        let mut state = self.state();
        state.queued = state.queued.saturating_sub(length);
        state.wake();
    }

    fn end(&self) {
        let mut state = self.state();
        state.over = true;
        state.wake();
    }
}

/// The connection, for russh.
pub struct Wire<S> {
    reader: ReadHalf<S>,
    /// `None` once russh shut it down.
    queue: Option<mpsc::UnboundedSender<Vec<u8>>>,
    backlog: Backlog,
}

impl<S: AsyncRead + AsyncWrite + Send + 'static> Wire<S> {
    pub fn new(stream: S, backlog: Backlog) -> Self {
        let (reader, writer) = tokio::io::split(stream);
        let (queue, queued) = mpsc::unbounded_channel();
        tokio::spawn(send(writer, queued, backlog.clone()));
        Wire {
            reader,
            queue: Some(queue),
            backlog,
        }
    }
}

impl<S> Drop for Wire<S> {
    fn drop(&mut self) {
        self.backlog.end();
    }
}

/// Sends what is queued, until russh drops the connection or it breaks.
async fn send<S: AsyncWrite>(
    mut writer: WriteHalf<S>,
    mut queued: mpsc::UnboundedReceiver<Vec<u8>>,
    backlog: Backlog,
) {
    while let Some(data) = queued.recv().await {
        let sent = tokio::select! {
            sent = writer.write_all(&data) => sent,
            // Without russh's session, do not wait for a server that does
            // not read.
            () = gone(&queued) => return,
        };
        if sent.is_err() {
            return;
        }
        backlog.sent(data.len());
    }
    let _ = writer.shutdown().await;
}

/// Completes a while after russh's session ended.
async fn gone(queued: &mpsc::UnboundedReceiver<Vec<u8>>) {
    const A_WHILE: Duration = Duration::from_secs(5);
    while !queued.is_closed() {
        tokio::time::sleep(A_WHILE).await;
    }
    tokio::time::sleep(A_WHILE).await;
}

impl<S: AsyncRead> AsyncRead for Wire<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.reader).poll_read(context, buffer)
    }
}

impl<S> AsyncWrite for Wire<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let broken = || io::Error::from(io::ErrorKind::BrokenPipe);
        let queue = self.queue.as_ref().ok_or_else(broken)?;
        // Counted first: it may be sent before this returns.
        self.backlog.queue(data.len());
        queue.send(data.to_vec()).map_err(|_| broken())?;
        Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.queue = None;
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::poll_fn;
    use tokio::io::{AsyncReadExt, duplex};

    #[tokio::test]
    async fn writing_never_waits_for_the_server_to_read() {
        const MUCH: usize = 2 * MAX_BACKLOG;
        let (near, mut far) = duplex(1024);
        let backlog = Backlog::default();
        let mut wire = Wire::new(near, backlog.clone());
        // The server writes and does not read; russh writes, then reads.
        far.write_all(b"hello").await.unwrap();
        let written = tokio::time::timeout(Duration::from_secs(5), wire.write_all(&[7; MUCH]));
        written.await.expect("never waits").unwrap();
        let mut hello = [0; 5];
        wire.read_exact(&mut hello).await.unwrap();
        assert_eq!(&hello, b"hello");

        // Visitors wait until it is sent.
        let room = |backlog: Backlog| async move {
            let room = poll_fn(|context| backlog.poll_room(context));
            tokio::time::timeout(Duration::from_millis(50), room)
                .await
                .is_ok()
        };
        assert!(!room(backlog.clone()).await);
        let mut all = vec![0; MUCH];
        far.read_exact(&mut all).await.unwrap();
        assert!(all.iter().all(|byte| *byte == 7));
        assert!(room(backlog.clone()).await);

        // So does what russh has and did not write yet.
        backlog.give(MAX_BACKLOG);
        assert!(!room(backlog.clone()).await);
        wire.write_all(b"x").await.unwrap();
        assert!(room(backlog.clone()).await);
        far.read_exact(&mut [0]).await.unwrap();

        // Nobody waits for a connection that is over.
        backlog.give(MAX_BACKLOG);
        drop(wire);
        assert!(room(backlog).await);
        assert_eq!(far.read(&mut [0]).await.unwrap(), 0, "closed");
    }
}
