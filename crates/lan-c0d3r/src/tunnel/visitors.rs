//! What strangers can hold of the gateway through the tunnel, once anyone
//! can reach it: a connection or a request
//! left half done keeps memory, and the gateway may have 512 MB.
//!
//! Both have a limit, and at the limit the oldest stranger gives way to the
//! newest, so a flood does not keep the owner from signing in. Connections
//! of whoever is signed in are never the ones to go.
//!
//! All connections share the SSH session, and russh stops the whole session
//! while one of them does not take its data. So each is read all the time,
//! into a buffer of its own; a stranger who fills it is cut off. Someone
//! signed in, who may be uploading, is waited for.

use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf, ReadHalf, WriteHalf,
};
use tokio::sync::oneshot;

use super::wire::Backlog;

/// Connections at once, of anyone. A page that loads opens a few dozen.
pub const MAX_CONNECTIONS: usize = 256;
/// API requests of strangers at once. Each may hold its body.
pub const MAX_REQUESTS: usize = 32;
/// How long such a request may take, its body included.
const REQUEST_TIME: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 15_000 });

/// What a connection may have sent that nobody has read yet: more than a
/// stranger's request can use.
const MAX_UNREAD: usize = 128 * 1024;
/// What a connection may send before it is known whose it is.
const MAX_UNKNOWN: usize = 64 * 1024;
/// How often a full buffer is looked at, while whose it is may be unknown.
const LOOK_AGAIN: Duration = Duration::from_millis(5);
/// How many times: for a stranger, and while it is not known.
const LOOKS: u32 = 10;
const LOOKS_UNKNOWN: u32 = 200;

/// Before the first request.
const UNKNOWN: u8 = 0;
/// A request is being looked at.
const ASKED: u8 = 1;
const STRANGER: u8 = 2;
const SIGNED_IN: u8 = 3;

/// Whether the connection's last request was from someone signed in.
#[derive(Clone, Debug, Default)]
pub struct SignedIn(Arc<AtomicU8>);

impl SignedIn {
    /// A request came, and who sent it is not known yet.
    pub fn ask(&self) {
        self.0.store(ASKED, Ordering::Relaxed);
    }

    pub fn set(&self, signed_in: bool) {
        let who = if signed_in { SIGNED_IN } else { STRANGER };
        self.0.store(who, Ordering::Relaxed);
    }

    fn get(&self) -> bool {
        self.who() == SIGNED_IN
    }

    fn who(&self) -> u8 {
        self.0.load(Ordering::Relaxed)
    }
}

/// Ends a connection, once.
#[derive(Clone)]
struct End(Arc<Mutex<Option<oneshot::Sender<()>>>>);

impl End {
    fn now(&self) {
        if let Some(end) = lock(&self.0).take() {
            let _ = end.send(());
        }
    }

    /// Whether the connection is over already.
    fn is_over(&self) -> bool {
        lock(&self.0)
            .as_ref()
            .is_none_or(oneshot::Sender::is_closed)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Moves what arrives on `from` to `to` until the connection is dropped.
async fn pump<S: AsyncRead>(
    mut from: ReadHalf<S>,
    to: DuplexStream,
    signed_in: SignedIn,
    end: End,
    mut dropped: oneshot::Receiver<()>,
) {
    let mut to = Some(to);
    let mut data = vec![0; 16 * 1024];
    let mut total = 0;
    loop {
        let read = tokio::select! {
            read = from.read(&mut data) => read,
            _ = &mut dropped => return,
        };
        let Ok(length @ 1..) = read else {
            // The end of what it sends, which its reader sees; what it gets
            // may still be on its way.
            drop(to);
            let _ = dropped.await;
            return;
        };
        // Once it is cut off, the rest is thrown away until it is dropped.
        let Some(open) = &mut to else { continue };
        total += length;
        let mut write = std::pin::pin!(open.write_all(&data[..length]));
        let mut looks = 0;
        let fine = loop {
            tokio::select! {
                biased;
                written = &mut write, if total <= MAX_UNKNOWN || signed_in.who() != UNKNOWN =>
                    break written.is_ok(),
                _ = &mut dropped => return,
                () = tokio::time::sleep(LOOK_AGAIN) => {
                    looks += 1;
                    let most = match signed_in.who() {
                        SIGNED_IN => continue,
                        STRANGER => LOOKS,
                        _ => LOOKS_UNKNOWN,
                    };
                    if looks > most {
                        break false;
                    }
                }
            }
        };
        if !fine {
            end.now();
            to = None;
        }
    }
}

/// The tunnel's open connections, oldest first.
#[derive(Default)]
pub struct Visitors(Vec<(SignedIn, End)>);

impl Visitors {
    /// Takes `stream` in, in place of the oldest stranger's if there are too
    /// many; `None` if nobody can go.
    pub fn admit<S>(&mut self, stream: S, backlog: Backlog) -> Option<Visit<S>>
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        self.0.retain(|(_, end)| !end.is_over());
        if self.0.len() >= MAX_CONNECTIONS {
            let oldest = self.0.iter().position(|(signed_in, _)| !signed_in.get())?;
            self.0.remove(oldest).1.now();
        }
        let (end, ended) = oneshot::channel();
        let end = End(Arc::new(Mutex::new(Some(end))));
        let signed_in = SignedIn::default();
        let (from, writer) = tokio::io::split(stream);
        let (to, reader) = tokio::io::duplex(MAX_UNREAD);
        let (alive, dropped) = oneshot::channel();
        tokio::spawn(pump(from, to, signed_in.clone(), end.clone(), dropped));
        self.0.push((signed_in.clone(), end));
        Some(Visit {
            reader,
            writer,
            backlog,
            signed_in,
            ended: Some(ended),
            _alive: alive,
        })
    }
}

/// A connection that ends when it has to give way.
pub struct Visit<S> {
    reader: DuplexStream,
    writer: WriteHalf<S>,
    /// Of the connection to the tunnel server, which it shares.
    backlog: Backlog,
    pub signed_in: SignedIn,
    /// `None` once it had to.
    ended: Option<oneshot::Receiver<()>>,
    /// Dropped with it, which stops its `pump`.
    _alive: oneshot::Sender<()>,
}

impl<S> Visit<S> {
    fn check(&mut self, context: &mut Context<'_>) -> io::Result<()> {
        if let Some(ended) = &mut self.ended
            && Pin::new(ended).poll(context).is_ready()
        {
            self.ended = None;
        }
        match self.ended {
            Some(_) => Ok(()),
            None => Err(io::ErrorKind::ConnectionAborted.into()),
        }
    }
}

impl<S> AsyncRead for Visit<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.check(context)?;
        Pin::new(&mut self.reader).poll_read(context, buffer)
    }
}

impl<S: AsyncWrite> AsyncWrite for Visit<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.check(context)?;
        ready!(self.backlog.poll_room(context));
        let written = ready!(Pin::new(&mut self.writer).poll_write(context, data));
        if let Ok(length) = written {
            self.backlog.give(length);
        }
        Poll::Ready(written)
    }

    /// So that hyper keeps the UI's files as they are, embedded, instead of
    /// copying each whole answer to memory. (Only the first piece is taken.)
    fn is_write_vectored(&self) -> bool {
        true
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(context)?;
        Pin::new(&mut self.writer).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(context)?;
        Pin::new(&mut self.writer).poll_shutdown(context)
    }
}

/// The API requests of strangers being answered, oldest first.
#[derive(Clone, Default)]
pub struct Strangers(Arc<Mutex<VecDeque<oneshot::Sender<()>>>>);

impl Strangers {
    /// Runs `request` until it is answered; `None` if it took too long or
    /// had to give way to newer ones.
    pub async fn run<T>(&self, request: impl Future<Output = T>) -> Option<T> {
        let (end, ended) = oneshot::channel();
        {
            let mut running = lock(&self.0);
            running.retain(|end| !end.is_closed());
            if running.len() >= MAX_REQUESTS
                && let Some(oldest) = running.pop_front()
            {
                let _ = oldest.send(());
            }
            running.push_back(end);
        }
        tokio::select! {
            answer = request => Some(answer),
            _ = ended => None,
            () = tokio::time::sleep(REQUEST_TIME) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn the_oldest_stranger_gives_way_and_the_owner_does_not() {
        let mut visitors = Visitors::default();
        let mut open = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            let (near, far) = duplex(16);
            open.push((visitors.admit(near, Backlog::default()).unwrap(), far));
        }
        open[0].0.signed_in.set(true);
        let mut waiting = read_briefly(&mut open[1].0).await;
        assert!(waiting.is_none(), "still open");

        let (near, _far) = duplex(16);
        let new = visitors.admit(near, Backlog::default()).unwrap();
        waiting = read_briefly(&mut open[1].0).await;
        assert!(waiting.unwrap().is_err(), "the oldest stranger is out");
        assert!(open[1].0.write_all(b"x").await.is_err());
        open[0].0.write_all(b"x").await.unwrap();
        open[2].0.write_all(b"x").await.unwrap();

        // With everyone signed in, a new one is refused.
        for (visit, _) in &open {
            visit.signed_in.set(true);
        }
        new.signed_in.set(true);
        assert!(visitors.admit(duplex(16).0, Backlog::default()).is_none());
        // One that ended leaves its place.
        open.pop();
        assert!(visitors.admit(duplex(16).0, Backlog::default()).is_some());
    }

    /// Reads for a moment: `None` if nothing happened.
    async fn read_briefly<S: AsyncRead + Unpin>(visit: &mut Visit<S>) -> Option<io::Result<usize>> {
        let mut byte = [0];
        tokio::time::timeout(Duration::from_millis(20), visit.read(&mut byte))
            .await
            .ok()
    }

    #[tokio::test]
    async fn what_nobody_reads_does_not_stop_the_session() {
        const MUCH: usize = 4 * MAX_UNREAD;
        let mut visitors = Visitors::default();
        // A stranger: all of it is taken, and they are cut off.
        let (near, mut far) = duplex(1024);
        let mut visit = visitors.admit(near, Backlog::default()).unwrap();
        visit.signed_in.set(false);
        let sent = far.write_all(&[0; MUCH]);
        tokio::time::timeout(Duration::from_secs(5), sent)
            .await
            .expect("never waits")
            .unwrap();
        assert!(visit.write_all(b"x").await.is_err());
        drop(visit);
        assert_eq!(far.read(&mut [0]).await.unwrap(), 0, "closed");

        // Someone signed in is waited for, and gets it all, also while a
        // new request of theirs is looked at.
        let (near, mut far) = duplex(1024);
        let mut visit = visitors.admit(near, Backlog::default()).unwrap();
        visit.signed_in.ask();
        let sender = tokio::spawn(async move {
            far.write_all(&[7; MUCH]).await.unwrap();
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!sender.is_finished());
        visit.signed_in.set(true);
        let mut all = Vec::new();
        visit.read_to_end(&mut all).await.unwrap();
        assert_eq!(all.len(), MUCH);
    }

    #[tokio::test]
    async fn half_done_requests_do_not_keep_new_ones_out() {
        let strangers = Strangers::default();
        let stuck: Vec<_> = (0..MAX_REQUESTS)
            .map(|_| {
                let strangers = strangers.clone();
                tokio::spawn(async move { strangers.run(std::future::pending::<()>()).await })
            })
            .collect();
        tokio::task::yield_now().await;
        assert_eq!(strangers.run(async { 7 }).await, Some(7));
        tokio::task::yield_now().await;
        assert_eq!(stuck.iter().filter(|task| task.is_finished()).count(), 1);
        // The rest run out of time.
        for task in stuck {
            assert_eq!(task.await.unwrap(), None);
        }
    }
}
