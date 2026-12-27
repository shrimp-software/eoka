//! WebSocket compression (`permessage-deflate`, RFC 7692) for a distant Chrome.
//!
//! tungstenite does not know the extension, so it runs on both sides of it.
//! [`Outbound`] hands tungstenite finished compressed frames. [`Inbound`] sits
//! between the socket and tungstenite and turns every compressed message into
//! plain frames, piece by piece: masks, pings, closing, joining fragments,
//! UTF-8 and the message size limit stay tungstenite's work, and a small
//! message that inflates without end stops at that limit.
//!
//! Compressed sizes can give secrets away (CRIME) when an attacker sees them,
//! has text of their own compressed next to the secret, and cannot simply read
//! it. A `ws://` connection can be read by whoever sees its sizes. Only inside
//! an encrypted tunnel would it take a page that sends requests to guess, for
//! example, a cookie, and a listener on that tunnel at the same time.

use std::io;
use std::task::{ready, Poll};

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use tokio::io::ReadBuf;
use tokio_tungstenite::tungstenite::http::HeaderMap;
use tokio_tungstenite::tungstenite::protocol::frame::coding::{Data, OpCode};
use tokio_tungstenite::tungstenite::protocol::frame::Frame;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

pub(super) const HEADER: &str = "sec-websocket-extensions";
/// Offered without parameters: a server may then neither limit the window of
/// our messages (the encoder has no such setting) nor assume that it can.
pub(super) const OFFER: &str = "permessage-deflate";

/// What the end of a sync flush looks like. Left out of every message.
const TAIL: [u8; 4] = [0, 0, 0xff, 0xff];
/// Shorter commands fit one packet with or without compression.
const MIN_BYTES: usize = 1024;

/// What the server's answer asks of our messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Agreed {
    /// Every message is compressed by itself.
    forget: bool,
}

/// The server's answer to [`OFFER`]: `None` when it declined.
pub(super) fn agreed(headers: &HeaderMap) -> io::Result<Option<Agreed>> {
    let mut answers = headers.get_all(HEADER).iter();
    let Some(answer) = answers.next() else {
        return Ok(None);
    };
    let agreed = answer.to_str().ok().and_then(parse_answer);
    if agreed.is_none() || answers.next().is_some() {
        return Err(invalid(format!(
            "the server answered with WebSocket extensions that were not offered: {answer:?}"
        )));
    }
    Ok(agreed)
}

fn parse_answer(answer: &str) -> Option<Agreed> {
    let mut parts = answer.split(';').map(str::trim);
    if !parts.next()?.eq_ignore_ascii_case(OFFER) {
        return None;
    }
    let mut agreed = Agreed::default();
    let mut seen = Vec::new();
    for part in parts {
        let (name, value) = match part.split_once('=') {
            Some((name, value)) => (name.trim_end(), Some(value.trim().trim_matches('"'))),
            None => (part, None),
        };
        let name = name.to_ascii_lowercase();
        match (name.as_str(), value) {
            // Inflating with the largest window reads both kinds of stream.
            ("server_no_context_takeover", None)
            | (
                "server_max_window_bits",
                Some("8" | "9" | "10" | "11" | "12" | "13" | "14" | "15"),
            ) => {}
            ("client_no_context_takeover", None) => agreed.forget = true,
            _ => return None,
        }
        if seen.contains(&name) {
            return None;
        }
        seen.push(name);
    }
    Some(agreed)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// Compresses commands on their way to tungstenite.
pub(super) struct Outbound {
    encoder: Compress,
    agreed: Agreed,
}

impl Outbound {
    pub(super) fn new(agreed: Agreed) -> Self {
        Self {
            encoder: Compress::new(Compression::default(), false),
            agreed,
        }
    }

    /// The message to send for `message`. Call it once for each message, in
    /// the order they are sent: later ones refer to earlier ones.
    pub(super) fn encode(&mut self, message: Message) -> Result<Message, WsError> {
        let mut input = match &message {
            Message::Text(text) if text.len() >= MIN_BYTES => text.as_bytes(),
            _ => return Ok(message),
        };
        let mut payload = Vec::with_capacity(input.len() / 2);
        // An encoder with room left has written everything.
        while !input.is_empty() || payload.len() == payload.capacity() {
            payload.reserve(MIN_BYTES);
            let before = self.encoder.total_in();
            self.encoder
                .compress_vec(input, &mut payload, FlushCompress::Sync)
                .map_err(io::Error::from)?;
            let taken = usize::try_from(self.encoder.total_in() - before).unwrap_or(usize::MAX);
            input = input.get(taken..).unwrap_or_default();
        }
        if !payload.ends_with(&TAIL) {
            return Err(invalid("the encoder did not flush a WebSocket message").into());
        }
        payload.truncate(payload.len() - TAIL.len());
        if self.agreed.forget {
            self.encoder.reset();
        }
        let mut frame = Frame::message(payload, OpCode::Data(Data::Text), true);
        frame.header_mut().rsv1 = true;
        Ok(Message::Frame(frame))
    }
}

/// Bytes read from the socket and not used yet.
struct Raw {
    bytes: Box<[u8]>,
    start: usize,
    end: usize,
}

impl Raw {
    fn new() -> Self {
        Self {
            bytes: vec![0; 64 * 1024].into(),
            start: 0,
            end: 0,
        }
    }

    fn unused(&self) -> &[u8] {
        &self.bytes[self.start..self.end]
    }

    /// Move up to `limit` bytes to `buf`; how many.
    fn move_to(&mut self, buf: &mut ReadBuf<'_>, limit: usize) -> usize {
        let count = self.unused().len().min(limit).min(buf.remaining());
        buf.put_slice(&self.unused()[..count]);
        self.start += count;
        count
    }

    /// Read more after the unused bytes; false at the end of the stream.
    fn fill(&mut self, read: &mut impl PollRead) -> Poll<io::Result<bool>> {
        self.bytes.copy_within(self.start..self.end, 0);
        self.end -= self.start;
        self.start = 0;
        let mut buf = ReadBuf::new(&mut self.bytes[self.end..]);
        ready!(read(&mut buf))?;
        let count = buf.filled().len();
        self.end += count;
        Poll::Ready(Ok(count > 0))
    }
}

/// Reads from the socket.
pub(super) trait PollRead: FnMut(&mut ReadBuf<'_>) -> Poll<io::Result<()>> {}
impl<F: FnMut(&mut ReadBuf<'_>) -> Poll<io::Result<()>>> PollRead for F {}

/// What the socket's bytes go through before tungstenite reads them.
#[derive(Default)]
pub(super) enum Inbound {
    /// Nothing: compression is not in use.
    #[default]
    Plain,
    /// The server's answer to the upgrade. It is passed on without the bytes
    /// behind it, which may be compressed frames already.
    Answer(Answer),
    Frames(Box<Frames>),
}

pub(super) struct Answer {
    raw: Raw,
    /// Bytes of the answer still to pass on, once all of it is here.
    left: Option<usize>,
}

impl Inbound {
    /// For a connection that offers compression. Call [`Self::start`] once
    /// tungstenite has read the answer.
    pub(super) fn offering() -> Self {
        Self::Answer(Answer {
            raw: Raw::new(),
            left: None,
        })
    }

    /// Read frames from here on. A server that declined sends no compressed
    /// ones, and any it sends regardless are for tungstenite to refuse.
    pub(super) fn start(&mut self, compressed: bool) {
        if let Self::Answer(answer) = std::mem::take(self) {
            if compressed || !answer.raw.unused().is_empty() {
                *self = Self::Frames(Box::new(Frames::new(answer.raw, compressed)));
            }
        }
    }

    pub(super) fn poll_read(
        &mut self,
        buf: &mut ReadBuf<'_>,
        mut read: impl PollRead,
    ) -> Poll<io::Result<()>> {
        match self {
            Self::Plain => read(buf),
            Self::Answer(answer) => answer.poll_read(buf, &mut read),
            Self::Frames(frames) => frames.poll_read(buf, &mut read),
        }
    }
}

impl Answer {
    fn poll_read(
        &mut self,
        buf: &mut ReadBuf<'_>,
        read: &mut impl PollRead,
    ) -> Poll<io::Result<()>> {
        let left = loop {
            if let Some(left) = self.left {
                break left;
            }
            let unused = self.raw.unused();
            let end = unused.windows(4).position(|bytes| bytes == b"\r\n\r\n");
            if let Some(end) = end {
                self.left = Some(end + 4);
            } else if unused.len() == self.raw.bytes.len() || !ready!(self.raw.fill(read))? {
                // No answer: tungstenite says what is wrong with it.
                self.left = Some(self.raw.unused().len());
            }
        };
        self.left = Some(left - self.raw.move_to(buf, left));
        Poll::Ready(Ok(()))
    }
}

/// Room for a frame header with a 16-bit length.
const FRAME_HEADER: usize = 4;
const FIN: u8 = 0x80;
const RSV1: u8 = 0x40;
const RSV: u8 = 0x70;
const MASKED: u8 = 0x80;

/// What to do with the bytes that come next.
enum Next {
    /// Read a frame header.
    Header,
    /// Pass on this many as they are.
    Copy(u64),
    /// Inflate this many. The frame is its message's last one if `fin`.
    Inflate { left: u64, fin: bool },
    /// Inflate what is left of [`TAIL`], which ends a message.
    Tail(&'static [u8]),
}

/// Turns compressed messages into plain frames; everything else passes as is.
pub(super) struct Frames {
    raw: Raw,
    compressed: bool,
    decoder: Decompress,
    next: Next,
    /// The opcode of the next plain frame while a compressed message is read:
    /// its own for the first, 0 for the ones that continue it.
    message: Option<u8>,
    /// A plain frame: room for the header, then `inflated` bytes.
    plain: Box<[u8]>,
    inflated: usize,
    /// The part of `plain` that is ready to be passed on.
    ready: std::ops::Range<usize>,
}

impl Frames {
    fn new(raw: Raw, compressed: bool) -> Self {
        Self {
            raw,
            compressed,
            decoder: Decompress::new(false),
            next: Next::Header,
            message: None,
            plain: vec![0; FRAME_HEADER + usize::from(u16::MAX)].into(),
            inflated: 0,
            ready: 0..0,
        }
    }

    fn poll_read(
        &mut self,
        buf: &mut ReadBuf<'_>,
        read: &mut impl PollRead,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        while buf.remaining() > 0 {
            if !self.ready.is_empty() {
                let count = self.ready.len().min(buf.remaining());
                let end = self.ready.start + count;
                buf.put_slice(&self.plain[self.ready.start..end]);
                self.ready.start = end;
                continue;
            }
            if let Next::Copy(left) = &mut self.next {
                let limit = usize::try_from(*left).unwrap_or(usize::MAX);
                let copied = self.raw.move_to(buf, limit);
                *left -= copied as u64;
                if *left == 0 {
                    self.next = Next::Header;
                }
                if copied > 0 {
                    continue;
                }
            } else if self.step()? {
                continue;
            }
            // Ask the socket only for a caller that has nothing yet.
            if buf.filled().len() > before || !ready!(self.raw.fill(read))? {
                break;
            }
        }
        Poll::Ready(Ok(()))
    }

    /// Work on the unused bytes; false when that takes more of them.
    fn step(&mut self) -> io::Result<bool> {
        match self.next {
            Next::Header => self.read_header(),
            Next::Copy(_) => Ok(false),
            Next::Inflate { left, fin } => {
                let limit = usize::try_from(left).unwrap_or(usize::MAX);
                let unused = self.raw.unused();
                let input = &unused[..unused.len().min(limit)];
                if input.is_empty() && left > 0 {
                    return Ok(false);
                }
                let (taken, full) = inflate(
                    &mut self.decoder,
                    input,
                    &mut self.plain,
                    &mut self.inflated,
                )?;
                self.raw.start += taken;
                let left = left - taken as u64;
                self.next = match (left, fin) {
                    (0, true) => Next::Tail(&TAIL),
                    (0, false) => Next::Header,
                    _ => Next::Inflate { left, fin },
                };
                // A control frame may follow, so nothing is held back.
                if full || (left == 0 && !fin && self.inflated > 0) {
                    self.finish_frame(false);
                }
                Ok(true)
            }
            Next::Tail(tail) => {
                let (taken, full) =
                    inflate(&mut self.decoder, tail, &mut self.plain, &mut self.inflated)?;
                self.next = Next::Tail(&tail[taken..]);
                if !full && taken == tail.len() {
                    self.next = Next::Header;
                }
                self.finish_frame(!full);
                Ok(true)
            }
        }
    }

    fn read_header(&mut self) -> io::Result<bool> {
        let unused = self.raw.unused();
        let &[first, second, ref rest @ ..] = unused else {
            return Ok(false);
        };
        let (size, payload) = match (second & !MASKED, rest) {
            (126, &[a, b, ..]) => (4, u64::from(u16::from_be_bytes([a, b]))),
            (127, &[a, b, c, d, e, f, g, h, ..]) => {
                (10, u64::from_be_bytes([a, b, c, d, e, f, g, h]))
            }
            (126 | 127, _) => return Ok(false),
            (short, _) => (2, u64::from(short)),
        };
        let (reserved, opcode, fin) = (first & RSV, first & 0x0f, first & FIN != 0);
        let masked = second & MASKED != 0;
        let is_data = opcode < 8;
        if self.message.is_some() && is_data {
            if opcode != 0 || reserved != 0 || masked {
                return Err(invalid("a compressed WebSocket message was cut short"));
            }
            self.next = Next::Inflate { left: payload, fin };
        } else if self.compressed && matches!(opcode, 1 | 2) && reserved == RSV1 && !masked {
            self.message = Some(opcode);
            self.next = Next::Inflate { left: payload, fin };
        } else {
            self.plain[..size].copy_from_slice(&unused[..size]);
            self.ready = 0..size;
            self.next = Next::Copy(payload.saturating_add(if masked { 4 } else { 0 }));
        }
        self.raw.start += size;
        Ok(true)
    }

    /// Put a header before the inflated bytes and let the frame go.
    fn finish_frame(&mut self, fin: bool) {
        let opcode = self.message.unwrap_or_default() | if fin { FIN } else { 0 };
        self.message = (!fin).then_some(0);
        let [high, low] = u16::try_from(self.inflated)
            .unwrap_or(u16::MAX)
            .to_be_bytes();
        let start = if self.inflated < 126 {
            self.plain[2..4].copy_from_slice(&[opcode, low]);
            2
        } else {
            self.plain[..4].copy_from_slice(&[opcode, 126, high, low]);
            0
        };
        self.ready = start..FRAME_HEADER + self.inflated;
        self.inflated = 0;
    }
}

/// Inflate `input` behind the bytes already in `plain`: how many bytes were
/// used, and whether `plain` is full, so that there may be more to come.
fn inflate(
    decoder: &mut Decompress,
    input: &[u8],
    plain: &mut [u8],
    inflated: &mut usize,
) -> io::Result<(usize, bool)> {
    let mut taken = 0;
    loop {
        let room = &mut plain[FRAME_HEADER + *inflated..];
        let (total_in, total_out) = (decoder.total_in(), decoder.total_out());
        let status = decoder
            .decompress(&input[taken..], room, FlushDecompress::Sync)
            .map_err(|error| invalid(format!("a WebSocket message does not inflate: {error}")))?;
        let used = usize::try_from(decoder.total_in() - total_in).unwrap_or(usize::MAX);
        let written = usize::try_from(decoder.total_out() - total_out).unwrap_or(usize::MAX);
        let full = written == room.len();
        taken += used;
        *inflated += written;
        if status == Status::StreamEnd {
            // A sender may end its stream with a message and start another.
            decoder.reset(false);
            if !full {
                continue;
            }
        }
        // Output may be left even after the last input: only a call that does
        // nothing says that there is none.
        if full || (used == 0 && written == 0) {
            if !full && taken < input.len() {
                return Err(invalid("a WebSocket message does not inflate"));
            }
            return Ok((taken, full));
        }
    }
}
