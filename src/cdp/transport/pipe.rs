//! Chrome's `DevTools` pipe (`--remote-debugging-pipe`): eoka writes
//! NUL-terminated JSON commands to Chrome's fd 3 and reads replies from its
//! fd 4. Unlike a debugging port, no other process can reach it.

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::pin::Pin;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver as StderrLines;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use futures_util::task::AtomicWaker;
use futures_util::{Sink, Stream};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::unix::pipe;
use tokio_tungstenite::tungstenite::error::CapacityError;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

use crate::cdp::poll::poll_blocking;
use crate::util::LockExt;
use crate::{Error, Result};

use super::interception::FetchInterceptor;
use super::pause_body::{BodyFilter, LARGE_FRAME};
use super::process::startup_exit;
use super::MAX_CDP_MESSAGE_BYTES;

/// The two pipe ends of a started Chrome, after the startup handshake.
pub(crate) struct ChromePipe {
    to_chrome: OwnedFd,
    from_chrome: OwnedFd,
}

/// The first command, answered once Chrome reads its pipe. Its id stays below
/// the transport's command ids, which start at 1.
const HANDSHAKE: &[u8] = b"{\"id\":0,\"method\":\"Browser.getVersion\"}\0";

/// How long Chrome may take to answer its first command.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

/// Take the pipe ends from `child` and wait until Chrome answers on them.
/// Fails with Chrome's stderr when it exits first, as a port launch does.
pub(super) fn handshake(
    child: &mut Child,
    stderr: &StderrLines<std::result::Result<String, String>>,
    cancelled: &AtomicBool,
) -> Result<ChromePipe> {
    let to_chrome: OwnedFd = child
        .stdin
        .take()
        .ok_or_else(|| Error::launch("No DevTools pipe to Chrome"))?
        .into();
    let from_chrome: OwnedFd = child
        .stdout
        .take()
        .ok_or_else(|| Error::launch("No DevTools pipe from Chrome"))?
        .into();
    let mut writer = std::fs::File::from(to_chrome);
    let mut reader = std::fs::File::from(from_chrome);
    let mut reply = Vec::new();
    if let Err(error) = writer.write_all(HANDSHAKE) {
        // Chrome closed its end: it is exiting, and its stderr says why.
        let exit = poll_blocking(
            Some(Instant::now() + Duration::from_secs(2)),
            Duration::from_millis(5),
            || child.try_wait().ok().flatten(),
        );
        return Err(if exit.is_some() {
            exited(child, stderr)
        } else {
            Error::launch(format!(
                "Failed to write to Chrome's DevTools pipe: {error}"
            ))
        });
    }
    let answered = poll_blocking(
        Some(Instant::now() + STARTUP_TIMEOUT),
        Duration::ZERO,
        || {
            if cancelled.load(Ordering::Acquire) {
                return Some(Err(Error::launch("Browser launch was cancelled")));
            }
            let mut ready = libc::pollfd {
                fd: reader.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd for a descriptor `reader` owns.
            let polled = unsafe { libc::poll(&raw mut ready, 1, 50) };
            if polled < 0 {
                let error = std::io::Error::last_os_error();
                return (error.kind() != std::io::ErrorKind::Interrupted).then(|| {
                    Err(Error::launch(format!(
                        "Failed waiting for Chrome's DevTools pipe: {error}"
                    )))
                });
            }
            if polled == 0 {
                return matches!(child.try_wait(), Ok(Some(_))).then(|| Err(exited(child, stderr)));
            }
            let mut chunk = [0; 4096];
            match reader.read(&mut chunk) {
                Ok(0) => Some(Err(exited(child, stderr))),
                Ok(read) => {
                    reply.extend_from_slice(chunk.get(..read).unwrap_or_default());
                    reply.contains(&0).then_some(Ok(()))
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => None,
                Err(error) => Some(Err(Error::launch(format!(
                    "Failed to read Chrome's DevTools pipe: {error}"
                )))),
            }
        },
    )
    .unwrap_or_else(|| {
        Err(Error::launch(format!(
            "Chrome did not answer on its DevTools pipe within {STARTUP_TIMEOUT:?}"
        )))
    });
    answered?;
    check_version_reply(&reply)?;
    Ok(ChromePipe {
        to_chrome: writer.into(),
        from_chrome: reader.into(),
    })
}

/// The launch error for a Chrome that closed its pipe, with its stderr.
fn exited(child: &mut Child, stderr: &StderrLines<std::result::Result<String, String>>) -> Error {
    let detail = stderr
        .recv_timeout(Duration::from_millis(250))
        .ok()
        .and_then(std::result::Result::err)
        .unwrap_or_else(|| "Chrome closed its DevTools pipe".to_string());
    startup_exit(child, "Chrome's DevTools pipe", &detail)
}

/// Chrome sends nothing unasked before eoka subscribes to anything, so the
/// first frame read is the handshake's answer.
fn check_version_reply(reply: &[u8]) -> Result<()> {
    let answered = reply
        .split(|byte| *byte == 0)
        .next()
        .and_then(|frame| serde_json::from_slice::<serde_json::Value>(frame).ok())
        .is_some_and(|reply| reply["id"] == 0 && reply.get("result").is_some());
    if answered {
        return Ok(());
    }
    Err(Error::launch(format!(
        "Chrome's first DevTools reply was not a version: {}",
        String::from_utf8_lossy(reply)
    )))
}

/// The write end, shared with [`PipeShutdown`] so shutting down closes it.
/// Closing it makes Chrome close itself, as its owner tether.
type SharedWriter = Arc<Mutex<Option<pipe::Sender>>>;

/// Stops a [`PipeSource`] from outside, as shutting down a socket would.
#[derive(Default)]
struct Stop {
    stopped: AtomicBool,
    waker: AtomicWaker,
}

/// Closes both directions of a pipe transport without the writer lock.
pub(super) struct PipeShutdown {
    writer: SharedWriter,
    stop: Arc<Stop>,
}

impl PipeShutdown {
    pub(super) fn shutdown(&self) {
        drop(self.writer.lock_unpoisoned().take());
        self.stop.stopped.store(true, Ordering::Release);
        self.stop.waker.wake();
    }
}

/// Register both pipe ends with the runtime and frame them as messages.
pub(super) fn open(
    pipe: ChromePipe,
    interception: Arc<FetchInterceptor>,
) -> Result<(PipeSink, PipeSource, PipeShutdown)> {
    let opened = |error: std::io::Error| {
        Error::transport(format!("Failed to open Chrome's DevTools pipe: {error}"))
    };
    let sender = pipe::Sender::from_owned_fd(pipe.to_chrome).map_err(opened)?;
    let receiver = pipe::Receiver::from_owned_fd(pipe.from_chrome).map_err(opened)?;
    let writer: SharedWriter = Arc::new(Mutex::new(Some(sender)));
    let stop = Arc::new(Stop::default());
    Ok((
        PipeSink {
            writer: Arc::clone(&writer),
            buffer: Vec::new(),
            written: 0,
            close_after: false,
        },
        PipeSource {
            receiver,
            buffer: Vec::new(),
            scanned: 0,
            filter: None,
            interception,
            chunk: vec![0; 64 * 1024],
            stop: Arc::clone(&stop),
            done: false,
        },
        PipeShutdown { writer, stop },
    ))
}

/// Messages to Chrome, each written as its text and a NUL byte. A close
/// message closes the pipe, which makes Chrome close itself.
pub(super) struct PipeSink {
    writer: SharedWriter,
    buffer: Vec<u8>,
    written: usize,
    close_after: bool,
}

impl PipeSink {
    fn close_writer(&self) {
        drop(self.writer.lock_unpoisoned().take());
    }
}

impl Sink<Message> for PipeSink {
    type Error = WsError;

    fn poll_ready(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<std::result::Result<(), WsError>> {
        self.poll_flush(cx)
    }

    fn start_send(self: Pin<&mut Self>, message: Message) -> std::result::Result<(), WsError> {
        let this = self.get_mut();
        match message {
            Message::Text(text) => {
                this.buffer.extend_from_slice(text.as_bytes());
                this.buffer.push(0);
            }
            Message::Close(_) => this.close_after = true,
            Message::Binary(_) | Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
        }
        Ok(())
    }

    fn poll_flush(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<std::result::Result<(), WsError>> {
        let this = self.get_mut();
        while let Some(pending) = this
            .buffer
            .get(this.written..)
            .filter(|rest| !rest.is_empty())
        {
            let mut writer = this.writer.lock_unpoisoned();
            let Some(sender) = writer.as_mut() else {
                return Poll::Ready(Err(WsError::AlreadyClosed));
            };
            match Pin::new(sender).poll_write(cx, pending) {
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(WsError::Io(std::io::ErrorKind::WriteZero.into())))
                }
                Poll::Ready(Ok(written)) => this.written += written,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(WsError::Io(error))),
                Poll::Pending => return Poll::Pending,
            }
        }
        this.buffer.clear();
        this.written = 0;
        if this.close_after {
            this.close_writer();
        }
        Poll::Ready(Ok(()))
    }

    fn poll_close(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<std::result::Result<(), WsError>> {
        let flushed = self.as_mut().poll_flush(cx);
        if flushed.is_ready() {
            self.close_writer();
        }
        flushed
    }
}

/// Messages from Chrome, split at NUL bytes. Ends when Chrome closes its end
/// or the transport shuts down.
pub(super) struct PipeSource {
    receiver: pipe::Receiver,
    buffer: Vec<u8>,
    /// How much of `buffer` holds no NUL.
    scanned: usize,
    /// Takes the rest of a frame whose body nobody reads; `buffer` is then
    /// empty until the frame ends.
    filter: Option<BodyFilter>,
    interception: Arc<FetchInterceptor>,
    chunk: Vec<u8>,
    stop: Arc<Stop>,
    done: bool,
}

fn text_message(frame: Vec<u8>) -> std::result::Result<Message, WsError> {
    String::from_utf8(frame)
        .map(|text| Message::Text(text.into()))
        .map_err(WsError::from)
}

impl Stream for PipeSource {
    type Item = std::result::Result<Message, WsError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(None);
        }
        this.stop.waker.register(cx.waker());
        if this.stop.stopped.load(Ordering::Acquire) {
            this.done = true;
            return Poll::Ready(None);
        }
        loop {
            let unscanned = this.buffer.get(this.scanned..).unwrap_or_default();
            if let Some(at) = unscanned.iter().position(|byte| *byte == 0) {
                let end = this.scanned + at;
                let mut frame: Vec<u8> = this.buffer.drain(..=end).collect();
                frame.pop();
                this.scanned = 0;
                return Poll::Ready(Some(text_message(frame)));
            }
            this.scanned = this.buffer.len();
            if this.buffer.len() > LARGE_FRAME && this.interception.ignores_body(&this.buffer) {
                let mut filter = BodyFilter::default();
                filter.feed(&std::mem::take(&mut this.buffer));
                this.scanned = 0;
                this.filter = Some(filter);
            }
            let size = this.buffer.len() + this.filter.as_ref().map_or(0, BodyFilter::len);
            if size > MAX_CDP_MESSAGE_BYTES {
                this.done = true;
                return Poll::Ready(Some(Err(WsError::Capacity(
                    CapacityError::MessageTooLong {
                        size,
                        max_size: MAX_CDP_MESSAGE_BYTES,
                    },
                ))));
            }
            let mut read = ReadBuf::new(&mut this.chunk);
            match Pin::new(&mut this.receiver).poll_read(cx, &mut read) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => {
                    this.done = true;
                    return Poll::Ready(Some(Err(WsError::Io(error))));
                }
                Poll::Ready(Ok(())) if read.filled().is_empty() => {
                    this.done = true;
                    return Poll::Ready(None);
                }
                Poll::Ready(Ok(())) => {
                    let read = read.filled();
                    let Some(mut filter) = this.filter.take() else {
                        this.buffer.extend_from_slice(read);
                        continue;
                    };
                    let mut parts = read.splitn(2, |byte| *byte == 0);
                    filter.feed(parts.next().unwrap_or_default());
                    if let Some(next) = parts.next() {
                        this.buffer.extend_from_slice(next);
                        return Poll::Ready(Some(text_message(filter.finish())));
                    }
                    this.filter = Some(filter);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use std::os::fd::FromRawFd;

    /// An OS pipe as (read end, write end).
    fn os_pipe() -> (OwnedFd, OwnedFd) {
        let mut fds = [0; 2];
        // SAFETY: `fds` has room for the two descriptors pipe(2) returns.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: pipe(2) just returned these descriptors and nothing else owns them.
        unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
    }

    /// A pipe transport and Chrome's ends of it.
    fn connected() -> (
        PipeSink,
        PipeSource,
        PipeShutdown,
        std::fs::File,
        std::fs::File,
    ) {
        connected_with(Arc::default())
    }

    fn connected_with(
        interception: Arc<FetchInterceptor>,
    ) -> (
        PipeSink,
        PipeSource,
        PipeShutdown,
        std::fs::File,
        std::fs::File,
    ) {
        let (chrome_reads, to_chrome) = os_pipe();
        let (from_chrome, chrome_writes) = os_pipe();
        let pipe = ChromePipe {
            to_chrome,
            from_chrome,
        };
        let (sink, source, shutdown) = open(pipe, interception).unwrap();
        (
            sink,
            source,
            shutdown,
            std::fs::File::from(chrome_reads),
            std::fs::File::from(chrome_writes),
        )
    }

    async fn text(source: &mut PipeSource) -> String {
        match source.next().await {
            Some(Ok(Message::Text(text))) => text.to_string(),
            other => panic!("expected a text message, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn messages_split_at_nul_bytes_across_reads() {
        let (_sink, mut source, _shutdown, _reads, mut chrome) = connected();
        chrome.write_all(b"{\"a\":1}\0{\"b\"").unwrap();
        assert_eq!(text(&mut source).await, "{\"a\":1}");
        chrome.write_all(b":2}\0{\"c\":3}\0").unwrap();
        assert_eq!(text(&mut source).await, "{\"b\":2}");
        assert_eq!(text(&mut source).await, "{\"c\":3}");
        drop(chrome);
        assert!(
            source.next().await.is_none(),
            "Chrome's exit ends the stream"
        );
    }

    /// An event about an upload of `size` bytes, as Chrome orders it.
    fn upload(method: &str, size: usize) -> String {
        let body = "x".repeat(size);
        format!(
            r#"{{"method":"{method}","params":{{"requestId":"r","request":{{"postData":"{body}","hasPostData":true}}}},"sessionId":"s"}}"#
        )
    }

    /// Send `frames` as Chrome would, and return their texts as received.
    async fn received(interception: Arc<FetchInterceptor>, frames: Vec<String>) -> Vec<String> {
        let (_sink, mut source, _shutdown, _reads, mut chrome) = connected_with(interception);
        let count = frames.len();
        let sent = std::thread::spawn(move || {
            for frame in frames {
                chrome.write_all(frame.as_bytes()).unwrap();
                chrome.write_all(&[0]).unwrap();
            }
        });
        let mut texts = Vec::new();
        for _ in 0..count {
            texts.push(text(&mut source).await);
        }
        sent.join().unwrap();
        assert!(
            source.buffer.capacity() <= 4 * LARGE_FRAME,
            "a large frame is not kept"
        );
        texts
    }

    #[tokio::test]
    async fn an_upload_nobody_reads_is_dropped_on_arrival() {
        let paused = "Fetch.requestPaused";
        let small = upload(paused, 1024);
        let texts = received(
            Arc::default(),
            vec![upload(paused, 9 * LARGE_FRAME), small.clone()],
        )
        .await;
        let dropped = r#"{"method":"Fetch.requestPaused","params":{"requestId":"r","request":{"postData":null,"hasPostData":true}},"sessionId":"s"}"#;
        assert_eq!(
            texts,
            [dropped.to_owned(), small],
            "the next frame is whole"
        );
    }

    #[tokio::test]
    async fn bodies_somebody_reads_stay_whole() {
        let size = 2 * LARGE_FRAME;
        let paused = upload("Fetch.requestPaused", size);
        let other = upload("Network.requestWillBeSent", size);
        let challenge = upload("Fetch.authRequired", size);

        // Challenges nobody answers go to subscribers.
        let open = Arc::<FetchInterceptor>::default();
        let sent = vec![other.clone(), challenge.clone()];
        assert_eq!(received(open, sent.clone()).await, sent);

        // A route anywhere may want the next pause.
        let routed = FetchInterceptor {
            proxy_auth: Some(("user".into(), "pass".into())),
            ..FetchInterceptor::default()
        };
        let (events, _pauses) = tokio::sync::mpsc::channel(1);
        routed.responses.lock().unwrap().insert(
            "another".into(),
            super::super::ResponseRoute {
                events,
                dropped: Arc::default(),
            },
        );
        let texts = received(Arc::new(routed), vec![paused.clone(), challenge]).await;
        assert_eq!(texts[0], paused);
        assert!(texts[1].len() < 1024, "eoka answers this one itself");
    }

    #[tokio::test]
    async fn commands_end_with_a_nul_and_close_shuts_chrome_s_input() {
        let (mut sink, _source, _shutdown, mut chrome, _writes) = connected();
        sink.send(Message::Text("{\"id\":1}".into())).await.unwrap();
        sink.send(Message::Close(None)).await.unwrap();
        let mut received = Vec::new();
        chrome.read_to_end(&mut received).unwrap();
        assert_eq!(received, b"{\"id\":1}\0");
        assert!(sink.send(Message::Text("late".into())).await.is_err());
    }

    #[tokio::test]
    async fn shutdown_ends_both_directions() {
        let (mut sink, mut source, shutdown, mut chrome, _writes) = connected();
        let next = tokio::spawn(async move { source.next().await.is_none() });
        shutdown.shutdown();
        assert!(next.await.unwrap(), "a shut down pipe ends its stream");
        let mut received = Vec::new();
        chrome.read_to_end(&mut received).unwrap();
        assert!(received.is_empty(), "Chrome reads end of file and closes");
        assert!(sink.send(Message::Text("late".into())).await.is_err());
    }
}
