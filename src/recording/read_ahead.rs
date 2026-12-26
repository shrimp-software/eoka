//! `IO.read` commands sent before the previous one is answered.
//!
//! One read per round trip makes a remote Chrome slow: a 20s recording is
//! about 200 chunks. Reads carry no offset, because Chrome may answer with
//! less than it was asked for; each continues where the one before it ended,
//! so replies are the stream's bytes in the order the reads were sent.

use std::collections::VecDeque;
use std::future::{poll_fn, Future};
use std::pin::Pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use futures_util::future::{maybe_done, MaybeDone};
use tokio::time::Instant;

use super::{CHUNK_BYTES, COMMAND_LIMIT};
use crate::cdp::types::{IoRead, IoReadResult};
use crate::cdp::Transport;
use crate::Error;

/// Most reads in flight: at most 1 MiB of video held in memory.
const MAX_READS: usize = 16;

/// A chunk that took longer than this came over a slow link, where reads
/// queued behind each other would run out their deadlines and hold up the
/// connection's other replies. Below it, a full window drains in under 16s.
const SLOW_CHUNK: Duration = Duration::from_secs(1);

type Reply = Pin<Box<dyn Future<Output = Result<IoReadResult, Error>> + Send>>;

/// The reads in flight on one stream, oldest first.
pub(super) struct ReadAhead {
    reads: VecDeque<Pin<Box<MaybeDone<Reply>>>>,
    /// How many reads to keep in flight.
    window: usize,
}

impl ReadAhead {
    pub(super) fn new() -> Self {
        Self {
            reads: VecDeque::new(),
            window: 1,
        }
    }

    /// The stream's next chunk. Tops up the reads in flight first; the wait
    /// for the oldest is bounded from now, not from when it was sent.
    pub(super) async fn next(
        &mut self,
        transport: &Arc<Transport>,
        session_id: &str,
        stream: &str,
    ) -> Result<IoReadResult, Error> {
        while self.reads.len() < self.window {
            let reply = read(Arc::clone(transport), session_id.into(), stream.into());
            let mut read = Box::pin(maybe_done(Box::pin(reply) as Reply));
            // The first poll queues the command, so reads reach Chrome in
            // the order they are kept here.
            poll_fn(|cx| {
                let _ = read.as_mut().poll(cx);
                Poll::Ready(())
            })
            .await;
            self.reads.push_back(read);
        }
        let started = Instant::now();
        let mut oldest = self
            .reads
            .pop_front()
            .ok_or_else(|| Error::transport("No recording read in flight"))?;
        tokio::time::timeout(COMMAND_LIMIT, oldest.as_mut())
            .await
            .map_err(|_| Error::timeout("IO.read did not complete within 10 seconds"))?;
        self.window = next_window(self.window, started.elapsed());
        oldest
            .as_mut()
            .take_output()
            .ok_or_else(|| Error::transport("Recording read ended without a reply"))?
    }

    /// Forgets the reads in flight. Unsent ones are withdrawn, and Chrome's
    /// replies to the others are ignored.
    pub(super) fn clear(&mut self) {
        self.reads.clear();
    }
}

async fn read(
    transport: Arc<Transport>,
    session_id: String,
    stream: String,
) -> Result<IoReadResult, Error> {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "CHUNK_BYTES is the constant 64 KiB"
    )]
    let params = IoRead {
        handle: &stream,
        size: CHUNK_BYTES as u32,
    };
    transport
        .send_to_session_str(&session_id, "IO.read", &params)
        .await
}

/// The window after a chunk that was waited for this long.
fn next_window(window: usize, waited: Duration) -> usize {
    if waited > SLOW_CHUNK {
        1
    } else {
        (window * 2).min(MAX_READS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_grows_to_its_bound_and_falls_back_on_a_slow_link() {
        let quick = Duration::from_millis(300);
        let mut window = ReadAhead::new().window;
        let mut seen = vec![window];
        for _ in 0..6 {
            window = next_window(window, quick);
            seen.push(window);
        }
        assert_eq!(seen, [1, 2, 4, 8, 16, 16, 16]);
        assert_eq!(next_window(window, Duration::from_millis(1001)), 1);
    }
}
