//! Notices a connection to a remote Chrome that died without closing.
//!
//! A network that goes away (a lost route, a suspended host, a tunnel whose
//! far side is gone) sends no TCP reset, so the socket looks open and every
//! command waits out its own deadline. While Chrome owes a reply, this counts
//! seconds without a single received byte, asks the browser itself to answer,
//! and gives the connection up when it stays silent. An idle connection is
//! never probed.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::*;

/// Silence is counted in ticks, not read off a clock: a machine that slept or
/// a paused process then loses one tick, not the whole allowance.
const TICK: Duration = Duration::from_secs(1);
/// Quiet ticks before the browser is asked to answer.
const PROBE_AFTER: u32 = 5;
/// Quiet ticks before the connection counts as lost. TCP retries a lost packet
/// after about 13s and then 26s, so a network that is back by then recovers, as
/// does a Chrome that was stopped for less.
const LOST_AFTER: u32 = 30;
/// Slowest upload waited for. A probe queues behind a large command still on
/// its way, so silence counts only once the command had time to arrive.
const SLOW_UPLOAD_BYTES_PER_TICK: usize = 32 * 1024;

/// Traffic on one WebSocket, as its stream, writer and watcher see it.
#[derive(Default)]
pub(super) struct Link {
    traffic: std::sync::Mutex<Traffic>,
    /// Signalled when `owed` turns true.
    command_sent: tokio::sync::Notify,
}

#[derive(Default)]
struct Traffic {
    /// Bytes arrived since the last tick, a part of a frame included.
    heard: bool,
    /// A command was written and nothing has arrived since. Its caller may
    /// have stopped waiting, but Chrome still answers it.
    owed: bool,
    /// The browser was asked to answer and has not yet.
    probing: bool,
    /// Ticks that large commands may still need to arrive.
    upload_ticks: usize,
}

impl Link {
    fn heard(&self) {
        let mut traffic = self.traffic.lock_unpoisoned();
        traffic.heard = true;
        traffic.owed = false;
        traffic.probing = false;
    }

    /// A command of `bytes` is about to be written.
    pub(super) fn sending_command(&self, bytes: usize) {
        let mut traffic = self.traffic.lock_unpoisoned();
        traffic.upload_ticks += bytes / SLOW_UPLOAD_BYTES_PER_TICK;
        if !std::mem::replace(&mut traffic.owed, true) {
            self.command_sent.notify_one();
        }
    }

    /// Whether the browser has left a probe unanswered so far.
    pub(super) fn is_doubtful(&self) -> bool {
        self.traffic.lock_unpoisoned().probing
    }

    /// Whether Chrome still owes a reply. Once it owes none, every command
    /// has arrived.
    fn awaits_reply(&self, pending: &PendingMap) -> bool {
        let pending = !pending.lock_unpoisoned().is_empty();
        let mut traffic = self.traffic.lock_unpoisoned();
        let awaits = pending || traffic.owed;
        if !awaits {
            traffic.upload_ticks = 0;
        }
        awaits
    }

    /// End a tick: whether it was quiet, with nothing left to upload.
    fn was_quiet(&self) -> bool {
        let mut traffic = self.traffic.lock_unpoisoned();
        let uploading = traffic.upload_ticks > 0;
        traffic.upload_ticks = traffic.upload_ticks.saturating_sub(1);
        !std::mem::take(&mut traffic.heard) && !uploading
    }

    /// Resolves once the connection is lost, with the reason.
    pub(super) async fn lost(&self, pending: &PendingMap, writer: &WriteQueue) -> String {
        loop {
            self.command_sent.notified().await;
            // What arrived while nobody watched is no answer to this command.
            self.traffic.lock_unpoisoned().heard = false;
            let mut quiet = 0;
            while self.awaits_reply(pending) {
                tokio::time::sleep(TICK).await;
                quiet = if self.was_quiet() { quiet + 1 } else { 0 };
                if quiet == PROBE_AFTER {
                    self.traffic.lock_unpoisoned().probing = true;
                    probe(writer);
                }
                if quiet == LOST_AFTER {
                    return format!(
                        "the browser sent nothing for {quiet}s, not even an answer to a ping"
                    );
                }
            }
        }
    }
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
}

impl LinkStream {
    pub(super) fn new(socket: TcpStream) -> Self {
        Self {
            socket,
            link: Arc::default(),
        }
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
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let read = Pin::new(&mut self.socket).poll_read(cx, buf);
        if buf.filled().len() > before {
            self.link.heard();
        }
        read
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
