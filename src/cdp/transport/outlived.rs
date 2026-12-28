//! Tells a connection that is over from a browser that is only out of reach.
//!
//! A laptop that slept, a new network or an expired NAT entry can end a
//! connection without a word to either side. TCP goes on retrying for about 15
//! minutes, although the browser would answer a new connection at once. So
//! while a [`Link`] is silent, this asks at the browser's address whether the
//! same browser is there, over a second connection that starts no `DevTools`
//! session. The first connection is given up only if the browser kept
//! answering there for longer than TCP waits between two retries: a connection
//! that survived the outage would have come back by then.

use std::net::SocketAddr;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::http::Uri;

use super::link::{EAGER_UNTIL, LATE_PROBE_EVERY};
use super::*;

/// How long an answer may take.
const ANSWER_WITHIN: Duration = Duration::from_secs(5);
/// Time between two questions, and between two after a long silence.
const ASK_EVERY: Duration = Duration::from_secs(5);
const ASK_LATE_EVERY: Duration = Duration::from_secs(LATE_PROBE_EVERY as u64);
/// TCP doubles its wait after every retry, up to two minutes. After an outage
/// of n seconds the next retry is at most about n seconds away.
const LONGEST_RETRY: u32 = 120;
/// Seconds on top, for that retry to be answered on a slow link.
const SPARE: u32 = 10;
/// Chrome's answer takes well under 1 KiB.
const MAX_ANSWER_BYTES: usize = 16 * 1024;

/// A browser that can be asked for without starting anything.
pub(super) struct BrowserAddress {
    address: SocketAddr,
    /// The random id in its WebSocket URL, new with every start of Chrome.
    id: String,
}

enum Answer {
    /// The browser at the other end of the link.
    Same,
    /// Something else. It may start a browser for whoever asks.
    Other,
    None,
}

impl BrowserAddress {
    /// `None` unless `ws_url` is what Chrome itself hands out. Another service
    /// may take a request for a new session, and wants a token to answer it.
    pub(super) fn new(ws_url: &str, socket: &TcpStream) -> Option<Self> {
        let url: Uri = ws_url.parse().ok()?;
        let id = url.path().strip_prefix("/devtools/browser/")?;
        let is_guid = id.len() == 36 && id.chars().all(|c| c == '-' || c.is_ascii_hexdigit());
        let has_token = url.query().is_some() || url.authority()?.as_str().contains('@');
        (is_guid && !has_token).then_some(Self {
            // Not the name: a lookup can hang while the network is down.
            address: socket.peer_addr().ok()?,
            id: id.to_owned(),
        })
    }

    async fn ask(&self) -> Answer {
        // Chrome refuses other hosts, against DNS rebinding.
        const REQUEST: &[u8] = b"GET /json/version HTTP/1.1\r\nHost: localhost\r\n\r\n";
        let mut reply = Vec::new();
        let names_browser = async {
            let mut socket = TcpStream::connect(self.address).await?;
            socket.write_all(REQUEST).await?;
            // Chrome keeps the connection open after its answer.
            while reply.len() < MAX_ANSWER_BYTES && socket.read_buf(&mut reply).await? > 0 {
                if String::from_utf8_lossy(&reply).contains(&self.id) {
                    return Ok(true);
                }
            }
            Ok::<_, std::io::Error>(false)
        };
        match tokio::time::timeout(ANSWER_WITHIN, names_browser).await {
            Ok(Ok(true)) => Answer::Same,
            _ if reply.starts_with(b"HTTP/1.1 200") => Answer::Other,
            _ => Answer::None,
        }
    }
}

/// Wait until the connection under `link` is over although nothing says so;
/// returns the seconds it has been silent. Never asks while the link works.
pub(super) async fn outlived(link: &Link, browser: &BrowserAddress) -> u32 {
    // The silence at the first of an unbroken run of answers.
    let mut answers_since = None;
    loop {
        let Some(quiet) = link.silence() else {
            answers_since = None;
            link.fell_silent().await;
            continue;
        };
        match browser.ask().await {
            Answer::Same => {
                // The link may have come back together with the answer.
                let Some(quiet) = link.silence() else {
                    continue;
                };
                let since = *answers_since.get_or_insert(quiet);
                if quiet >= since + since.min(LONGEST_RETRY) + SPARE {
                    return quiet;
                }
            }
            Answer::Other => std::future::pending().await,
            Answer::None => answers_since = None,
        }
        let late = quiet >= EAGER_UNTIL && answers_since.is_none();
        tokio::time::sleep(if late { ASK_LATE_EVERY } else { ASK_EVERY }).await;
    }
}
