//! Notices a browser that has gone silent on a connection that looks open.
//!
//! A network that goes away (a lost route, a suspended host, a tunnel whose
//! far side is gone) sends no TCP reset, so every command waits out its own
//! deadline. While Chrome owes a reply, this counts seconds without a single
//! received byte and asks the browser itself to answer. Once it stays silent,
//! commands that only want an answer fail at once. The connection and its
//! sessions are kept, and the first byte to arrive ends the silence. The
//! connection is over once its socket says so, or once the browser has long been
//! answering elsewhere (see [`outlived`]). An idle connection is never probed.

use std::convert::Infallible;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::deflate::{Agreed, Inbound, Outbound};
use super::outlived::{self, BrowserAddress};
use super::*;

/// Silence is counted in ticks, not read off a clock: a machine that slept or
/// a paused process then loses one tick, not the whole allowance.
const TICK: Duration = Duration::from_secs(1);
/// Quiet ticks before the browser is asked for an answer, and between two
/// requests until it counts as silent.
const PROBE_EVERY: u32 = 5;
/// Quiet ticks before commands are refused. TCP retries a lost packet after
/// about 13s and then 26s, so calls ride out an outage that ends by then.
const SILENT_AFTER: u32 = 30;
/// Quiet ticks up to which a silent browser is asked at every tick, so a tunnel
/// that dropped the earlier requests is noticed as soon as it works again.
pub(super) const EAGER_UNTIL: u32 = 600;
/// Ticks between two requests after that. A container paused for days must not
/// find its socket buffers filled by them.
pub(super) const LATE_PROBE_EVERY: u32 = 60;
/// Slowest upload waited for. A probe queues behind a large command still on
/// its way, so silence counts only once the command had time to arrive.
const SLOW_UPLOAD_BYTES_PER_TICK: usize = 32 * 1024;
/// Fewer bytes than this while something is awaited are a pong or a stray
/// event, not a large reply on its way.
const DELIVERING_BYTES: u64 = 4 * 1024;

/// Traffic on one WebSocket, as its stream, writer and watcher see it.
#[derive(Default)]
pub(super) struct Link {
    traffic: std::sync::Mutex<Traffic>,
    /// Signalled when `owed` turns true.
    command_sent: tokio::sync::Notify,
    /// How long Chrome took to answer the upgrade, if a network lies between
    /// here and there.
    distance: std::sync::OnceLock<Duration>,
    /// Signalled when the browser starts to count as silent.
    fell_silent: tokio::sync::Notify,
}

#[derive(Default)]
struct Traffic {
    /// Ticks since a byte arrived, a part of a frame included.
    quiet: u32,
    /// Bytes that have arrived so far.
    received: u64,
    /// A command was written and nothing has arrived since. Its caller may
    /// have stopped waiting, but Chrome still answers it.
    owed: bool,
    /// A command was refused since the last tick.
    refused: bool,
    /// Ticks that large commands may still need to arrive.
    upload_ticks: usize,
    /// A large command may still be on its way, however slowly.
    uploading: bool,
}

impl Link {
    pub(super) fn set_distant(&self, answered_in: Duration) {
        let _ = self.distance.set(answered_in);
    }

    pub(super) fn distance(&self) -> Option<Duration> {
        self.distance.get().copied()
    }

    fn heard(&self, bytes: usize) {
        let mut traffic = self.traffic.lock_unpoisoned();
        traffic.quiet = 0;
        traffic.received = traffic.received.saturating_add(bytes as u64);
        traffic.owed = false;
    }

    /// A command of `bytes` is about to be written.
    pub(super) fn sending_command(&self, bytes: usize) {
        let mut traffic = self.traffic.lock_unpoisoned();
        let ticks = bytes / SLOW_UPLOAD_BYTES_PER_TICK;
        traffic.upload_ticks += ticks;
        traffic.uploading |= ticks > 0;
        if !std::mem::replace(&mut traffic.owed, true) {
            self.command_sent.notify_one();
        }
    }

    /// Whether the browser has left a probe unanswered so far.
    pub(super) fn is_doubtful(&self) -> bool {
        self.traffic.lock_unpoisoned().quiet >= PROBE_EVERY
    }

    /// Wait for `answer`, but only while the link keeps delivering data: until
    /// one `window` brings next to none.
    pub(super) async fn while_delivering(
        &self,
        window: Duration,
        answer: impl std::future::Future<Output = ()>,
    ) {
        let mut answer = std::pin::pin!(answer);
        let received = || self.traffic.lock_unpoisoned().received;
        let mut before = received();
        while tokio::time::timeout(window, answer.as_mut()).await.is_err() {
            let now = received();
            if now - before < DELIVERING_BYTES {
                return;
            }
            before = now;
        }
    }

    /// Refuse `method` while the browser is silent, if it is a command to
    /// refuse. It has not been sent then, and works again after the silence.
    pub(super) fn check(&self, method: &str) -> Result<()> {
        let mut traffic = self.traffic.lock_unpoisoned();
        let quiet = traffic.quiet;
        if quiet < SILENT_AFTER || !only_asks(method) {
            return Ok(());
        }
        traffic.refused = true;
        drop(traffic);
        Err(Error::coded(
            crate::ErrorCode::Unresponsive,
            format!(
                "CDP command {method} was not sent: the browser has sent nothing for {quiet}s, \
                 not even an answer to a ping. The connection to it may be lost, or Chrome is \
                 stopped; calls work again once it answers"
            ),
        ))
    }

    /// Seconds without a byte once the browser counts as silent. `None` too
    /// while an upload may be what keeps it from answering.
    pub(super) fn silence(&self) -> Option<u32> {
        let traffic = self.traffic.lock_unpoisoned();
        (traffic.quiet >= SILENT_AFTER && !traffic.uploading).then_some(traffic.quiet)
    }

    /// Wait for the next silence to begin.
    pub(super) async fn fell_silent(&self) {
        self.fell_silent.notified().await;
    }

    /// Whether Chrome still owes a reply. Once it owes none, every command
    /// has arrived.
    fn awaits_reply(&self, pending: &PendingMap) -> bool {
        let pending = !pending.lock_unpoisoned().is_empty();
        let mut traffic = self.traffic.lock_unpoisoned();
        let awaits = pending || traffic.owed;
        if !awaits {
            traffic.quiet = 0;
            traffic.upload_ticks = 0;
            traffic.uploading = false;
        }
        awaits
    }

    /// End a tick; whether to ask the browser for an answer. A refused call
    /// asks at the next tick, so a caller who tries again soon gets through.
    pub(super) fn tick(&self) -> bool {
        let mut traffic = self.traffic.lock_unpoisoned();
        if traffic.upload_ticks > 0 {
            traffic.upload_ticks -= 1;
            return false;
        }
        traffic.quiet = traffic.quiet.saturating_add(1);
        if traffic.quiet == SILENT_AFTER {
            self.fell_silent.notify_one();
        }
        let every = match traffic.quiet {
            ..SILENT_AFTER => PROBE_EVERY,
            SILENT_AFTER..EAGER_UNTIL => 1,
            _ => LATE_PROBE_EVERY,
        };
        std::mem::take(&mut traffic.refused) || traffic.quiet % every == 0
    }

    /// Count the silence and probe for its end, for as long as this is polled.
    async fn watch(&self, pending: &PendingMap, writer: &WriteQueue) -> Infallible {
        loop {
            self.command_sent.notified().await;
            while self.awaits_reply(pending) {
                tokio::time::sleep(TICK).await;
                if self.tick() {
                    probe(writer);
                }
            }
        }
    }
}

/// Run the `reader`, watching its link alongside. The watch never ends; it
/// stops with the reader. `give_up` ends the reader if the connection to
/// `browser` turns out to be over.
pub(super) async fn watch_while(
    reader: impl std::future::Future<Output = ()>,
    link: Option<Arc<Link>>,
    pending: Arc<PendingMap>,
    writer: WriteQueue,
    browser: Option<BrowserAddress>,
    give_up: impl FnOnce(&str),
) {
    let Some(link) = link else {
        drop(writer);
        return reader.await;
    };
    let outlived = async {
        if let Some(browser) = browser {
            let quiet = outlived::outlived(&link, &browser).await;
            give_up(&format!(
                "nothing arrived for {quiet}s, while the browser answered new connections"
            ));
        }
        std::future::pending::<()>().await;
    };
    let watch = futures_util::future::join(link.watch(&pending, &writer), outlived);
    futures_util::future::select(std::pin::pin!(reader), std::pin::pin!(watch)).await;
}

/// Commands worth nothing once their caller has stopped waiting: questions, and
/// script the caller would run again. Everything else is sent and waited for as
/// ever, because it should take effect once the browser is back: releasing a
/// held button, letting a paused request go, closing a tab, a navigation.
fn only_asks(method: &str) -> bool {
    matches!(
        method,
        "Runtime.evaluate"
            | "Runtime.callFunctionOn"
            | "Runtime.getProperties"
            | "Page.captureScreenshot"
            | "Page.createIsolatedWorld"
            | "Page.getFrameTree"
            | "Page.getLayoutMetrics"
            | "Page.getNavigationHistory"
            | "Page.printToPDF"
            | "Target.getTargetInfo"
            | "Target.getTargets"
    ) || method.starts_with("DOM.")
        || method.starts_with("Accessibility.")
}

/// Ask for a byte from the other end, in two ways: a proxy may ignore pings,
/// and Chrome answers them even while its main thread is busy. The reader
/// drops both answers.
fn probe(writer: &WriteQueue) {
    let version = format!(r#"{{"id":{AUTO_ID_MAX},"method":"Browser.getVersion"}}"#);
    for message in [
        Message::Ping(Vec::new().into()),
        Message::Text(version.into()),
    ] {
        reader::queue_automatic(writer, message);
    }
}

/// The TCP socket under the WebSocket, reporting what arrives to a [`Link`].
/// A large reply arrives over many reads before the WebSocket yields it.
pub(super) struct LinkStream {
    socket: TcpStream,
    link: Arc<Link>,
    inbound: Inbound,
    agreed: Option<Agreed>,
}

impl LinkStream {
    pub(super) fn new(socket: TcpStream) -> Self {
        Self {
            socket,
            link: Arc::default(),
            inbound: Inbound::Plain,
            agreed: None,
        }
    }

    /// For a WebSocket whose upgrade request offers compression.
    pub(super) fn offering_compression(socket: TcpStream) -> Self {
        Self {
            inbound: Inbound::offering(),
            ..Self::new(socket)
        }
    }

    /// Go by the server's answer to that offer, before the first frame is read.
    pub(super) fn set_compression(&mut self, agreed: Option<Agreed>) {
        self.inbound.start(agreed.is_some());
        self.agreed = agreed;
    }

    /// Whether messages are compressed.
    pub(super) fn is_compressed(&self) -> bool {
        self.agreed.is_some()
    }

    /// What compresses the messages to send, if anything does.
    pub(super) fn outbound(&self) -> Option<Outbound> {
        self.agreed.map(Outbound::new)
    }

    pub(super) fn socket(&self) -> &TcpStream {
        &self.socket
    }

    pub(super) fn link(&self) -> Arc<Link> {
        Arc::clone(&self.link)
    }
}

impl AsyncRead for LinkStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let Self {
            socket,
            link,
            inbound,
            ..
        } = self.get_mut();
        inbound.poll_read(buf, |buf: &mut ReadBuf<'_>| {
            let before = buf.filled().len();
            let read = Pin::new(&mut *socket).poll_read(cx, buf);
            let received = buf.filled().len() - before;
            if received > 0 {
                link.heard(received);
            }
            read
        })
    }
}

impl AsyncWrite for LinkStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.socket).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.socket).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.socket.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}
