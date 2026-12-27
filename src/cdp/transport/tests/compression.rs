use std::io::{Read, Write};
use std::task::Poll;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::error::{CapacityError, ProtocolError};
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocket};
use tokio_tungstenite::tungstenite::Error as WsError;

use super::super::deflate::{agreed, Inbound, Outbound, HEADER};
use super::*;

const ANSWER: &[u8] = b"HTTP/1.1 101 Switching Protocols\r\n\r\n";

/// Serves `wire` in reads of at most `piece` bytes, through [`Inbound`].
struct Served<'a> {
    inbound: Inbound,
    wire: &'a [u8],
    piece: usize,
    delivered: usize,
}

impl<'a> Served<'a> {
    /// Past the server's answer, which arrives together with the frames.
    fn new(answer_and_wire: &'a [u8], piece: usize, compressed: bool) -> Self {
        let mut served = Self {
            inbound: Inbound::offering(),
            wire: answer_and_wire,
            piece,
            delivered: 0,
        };
        let mut answer = Vec::new();
        while answer.len() < ANSWER.len() {
            let mut buf = [0; 1000];
            let count = served.read(&mut buf).unwrap();
            assert!(count > 0);
            answer.extend_from_slice(&buf[..count]);
        }
        assert_eq!(answer, ANSWER, "frames must not pass with the answer");
        served.inbound.start(compressed);
        served.delivered = 0;
        served
    }
}

impl Read for Served<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut buf = tokio::io::ReadBuf::new(buf);
        let (wire, piece) = (&mut self.wire, self.piece);
        let read = self
            .inbound
            .poll_read(&mut buf, |buf: &mut tokio::io::ReadBuf<'_>| {
                let (now, later) = wire.split_at(wire.len().min(piece).min(buf.remaining()));
                buf.put_slice(now);
                *wire = later;
                Poll::Ready(Ok(()))
            });
        assert!(matches!(read, Poll::Ready(_)));
        let Poll::Ready(read) = read else {
            return Ok(0);
        };
        read?;
        self.delivered += buf.filled().len();
        Ok(buf.filled().len())
    }
}

impl Write for Served<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// What tungstenite makes of `wire`, up to its first error.
fn receive_in(wire: &[u8], piece: usize, compressed: bool) -> (Vec<Message>, WsError) {
    let wire = [ANSWER, wire].concat();
    let served = Served::new(&wire, piece, compressed);
    let mut socket = WebSocket::from_raw_socket(served, Role::Client, Some(ws_config()));
    let mut messages = Vec::new();
    loop {
        match socket.read() {
            Ok(message) => messages.push(message),
            Err(error) => return (messages, error),
        }
    }
}

/// [`receive_in`], the same for every way the bytes may arrive.
fn receive(wire: &[u8]) -> (Vec<Message>, WsError) {
    let whole = receive_in(wire, usize::MAX, true);
    for piece in 1..=wire.len().min(20) {
        let (messages, error) = receive_in(wire, piece, true);
        assert!(messages == whole.0, "in pieces of {piece}");
        assert_eq!(error.to_string(), whole.1.to_string(), "pieces of {piece}");
    }
    whole
}

fn at_end(error: &WsError) -> bool {
    matches!(
        error,
        WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake)
    )
}

/// A server frame.
fn frame(first: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![first];
    match payload.len() {
        short @ 0..=125 => frame.push(u8::try_from(short).unwrap()),
        medium @ 126..=0xffff => {
            frame.push(126);
            frame.extend(u16::try_from(medium).unwrap().to_be_bytes());
        }
        long => {
            frame.push(127);
            frame.extend((long as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(payload);
    frame
}

/// Compresses as Chrome does: messages of any size.
struct Encoder(flate2::Compress);

impl Encoder {
    fn new() -> Self {
        Self(flate2::Compress::new(flate2::Compression::default(), false))
    }

    fn encode(&mut self, text: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len() + text.len() / 8 + 1024);
        let sync = flate2::FlushCompress::Sync;
        let before = self.0.total_in();
        self.0.compress_vec(text, &mut out, sync).unwrap();
        assert_eq!(self.0.total_in() - before, text.len() as u64);
        assert!(out.ends_with(&[0, 0, 0xff, 0xff]));
        out.truncate(out.len() - 4);
        out
    }
}

/// JSON-like text that repeats itself, with stretches that do not compress.
fn some_text(rng: &mut fastrand::Rng, length: usize) -> String {
    let mut text = String::new();
    while text.len() < length {
        match rng.u8(..4) {
            0 => text.extend((0..rng.usize(..3000)).map(|_| rng.alphanumeric())),
            1 => text.push_str("cookie: ключ=значение; "),
            _ => text.push_str(r#"{"method":"Network.requestWillBeSent","params":{}}"#),
        }
    }
    text
}

#[test]
fn reads_the_examples_of_rfc_7692() {
    let hello = Message::Text("Hello".into());
    let one = [0xc1, 0x07, 0xf2, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00];
    let examples: [(&str, &[u8], usize); 6] = [
        ("one block", &one, 1),
        (
            "two fragments",
            &[0x41, 3, 0xf2, 0x48, 0xcd, 0x80, 4, 0xc9, 0xc9, 0x07, 0x00],
            1,
        ),
        (
            "a window shared by two messages",
            &[
                0xc1, 7, 0xf2, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00, 0xc1, 5, 0xf2, 0x00, 0x11, 0x00,
                0x00,
            ],
            2,
        ),
        (
            "a block without compression",
            &[
                0xc1, 0x0b, 0x00, 0x05, 0x00, 0xfa, 0xff, 0x48, 0x65, 0x6c, 0x6c, 0x6f, 0x00,
            ],
            1,
        ),
        (
            "a final block, then a new stream",
            &[
                0xc1, 8, 0xf3, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00, 0x00, 0xc1, 7, 0xf2, 0x48, 0xcd,
                0xc9, 0xc9, 0x07, 0x00,
            ],
            2,
        ),
        (
            "two blocks",
            &[
                0xc1, 0x0d, 0xf2, 0x48, 0x05, 0x00, 0x00, 0x00, 0xff, 0xff, 0xca, 0xc9, 0xc9, 0x07,
                0x00,
            ],
            1,
        ),
    ];
    for (name, wire, count) in examples {
        let (messages, error) = receive(wire);
        assert_eq!(messages, vec![hello.clone(); count], "{name}");
        assert!(at_end(&error), "{name}: {error}");
    }
    // The same bytes where compression was declined are a protocol error.
    let (messages, error) = receive_in(&one, usize::MAX, false);
    assert!(messages.is_empty());
    assert!(matches!(
        error,
        WsError::Protocol(ProtocolError::NonZeroReservedBits)
    ));
}

#[test]
fn control_frames_and_plain_messages_mix_with_compressed_ones() {
    let text = some_text(&mut fastrand::Rng::with_seed(1), 200_000);
    let mut encoder = Encoder::new();
    let packed = encoder.encode(text.as_bytes());
    let (first, rest) = packed.split_at(packed.len() / 3);
    let (second, third) = rest.split_at(rest.len() / 2);
    let wire = [
        frame(0x81, b"plain"),
        frame(0x41, first),
        frame(0x89, b"ping"),
        frame(0x00, second),
        frame(0x8a, b"pong"),
        frame(0x00, b""),
        frame(0x80, third),
        frame(0x01, b"in "),
        frame(0x89, b""),
        frame(0x80, b"parts"),
        frame(0xc1, &encoder.encode(b"")),
        frame(0xc2, &encoder.encode(&[0xff, 0x00])),
        frame(0x88, &[0x03, 0xe8]),
    ]
    .concat();
    let (messages, error) = receive(&wire);
    let expected = [
        Message::Text("plain".into()),
        Message::Ping("ping".into()),
        Message::Pong("pong".into()),
        Message::Text(text.into()),
        Message::Ping(Vec::new().into()),
        Message::Text("in parts".into()),
        Message::Text("".into()),
        Message::Binary(vec![0xff, 0x00].into()),
    ];
    for (message, expected) in messages.iter().zip(&expected) {
        assert!(message == expected, "{} bytes", message.len());
    }
    assert!(messages[expected.len()].is_close());
    assert_eq!(messages.len(), expected.len() + 1);
    assert!(!matches!(error, WsError::Io(_)), "{error}");
}

#[test]
fn refuses_what_the_extension_does_not_allow() {
    let packed = Encoder::new().encode(b"Hello");
    let (head, tail) = packed.split_at(3);
    let masked = [vec![0xc1, 0x87, 1, 2, 3, 4], packed.clone()].concat();
    let refused = [
        ("a compressed ping", frame(0xc9, &packed)),
        ("RSV2", frame(0xe1, &packed)),
        ("a masked frame", masked),
        ("a lone continuation", frame(0xc0, &packed)),
        (
            "RSV1 on a continuation",
            [frame(0x41, head), frame(0xc0, tail)].concat(),
        ),
        (
            "a message inside another",
            [frame(0x41, head), frame(0xc1, &packed)].concat(),
        ),
        (
            "a compressed message inside a plain one",
            [frame(0x01, b"a"), frame(0xc1, &packed)].concat(),
        ),
        ("a reserved block type", frame(0xc1, &[0xff; 20])),
        ("text that is not UTF-8", {
            frame(0xc1, &Encoder::new().encode(&[0xff, 0xff]))
        }),
    ];
    for (name, wire) in refused {
        let wire = [wire, frame(0x81, b"must not arrive")].concat();
        let (messages, error) = receive(&wire);
        assert!(messages.is_empty(), "{name}: {messages:?}");
        assert!(!at_end(&error), "{name}: {error}");
    }
}

#[test]
fn a_message_that_inflates_without_end_stops_at_the_size_limit() {
    let limit = 4 * 1024 * 1024;
    // 256 MiB of zeros in about 256 KiB.
    let mut encoder = Encoder::new();
    let zeros = vec![0; 16 * 1024 * 1024];
    let bomb: Vec<u8> = (0..16)
        .flat_map(|_| [encoder.encode(&zeros), vec![0, 0, 0xff, 0xff]].concat())
        .collect();
    assert!(bomb.len() < limit / 4);
    let wire = [ANSWER, &frame(0xc1, &bomb)].concat();
    let config = ws_config().max_message_size(Some(limit));
    let served = Served::new(&wire, usize::MAX, true);
    let mut socket = WebSocket::from_raw_socket(served, Role::Client, Some(config));
    let error = socket.read().unwrap_err();
    assert!(
        matches!(
            error,
            WsError::Capacity(CapacityError::MessageTooLong { .. })
        ),
        "{error}"
    );
    let inflated = socket.get_ref().delivered;
    assert!(inflated < limit + 512 * 1024, "{inflated} bytes inflated");
}

#[test]
fn random_messages_arrive_unchanged() {
    for seed in 0..60 {
        let mut rng = fastrand::Rng::with_seed(seed);
        let mut encoder = Encoder::new();
        let mut wire = Vec::new();
        let mut sent = Vec::new();
        for _ in 0..rng.usize(1..12) {
            let limit = rng.choice([10, 200, 65_535, 300_000]).unwrap();
            let length = rng.usize(..limit);
            let text = some_text(&mut rng, length);
            if rng.u8(..5) == 0 {
                wire.extend(frame(0x81, text.as_bytes()));
            } else {
                let packed = encoder.encode(text.as_bytes());
                let mut rest = &packed[..];
                let mut first = 0x41;
                while rng.bool() {
                    let (now, later) = rest.split_at(rng.usize(..=rest.len()));
                    wire.extend(frame(first, now));
                    (first, rest) = (0, later);
                }
                wire.extend(frame(first | 0x80, rest));
            }
            sent.push(Message::Text(text.into()));
        }
        let piece = rng.usize(1..100_000);
        let (messages, error) = receive_in(&wire, piece, true);
        assert!(messages == sent, "seed {seed}, pieces of {piece}");
        assert!(at_end(&error), "seed {seed}: {error}");
    }
}

/// Damaged input may fail or read as something else, but never hang or panic.
#[test]
fn damaged_messages_never_hang() {
    let text = some_text(&mut fastrand::Rng::with_seed(7), 20_000);
    let wire = frame(0xc1, &Encoder::new().encode(text.as_bytes()));
    for seed in 0..300 {
        let mut rng = fastrand::Rng::with_seed(seed);
        let mut damaged = wire.clone();
        for _ in 0..rng.usize(1..6) {
            let at = rng.usize(..damaged.len());
            damaged[at] = rng.u8(..);
        }
        damaged.truncate(rng.usize(..=damaged.len()));
        receive_in(&damaged, rng.usize(1..5000), true);
    }
}

#[test]
fn commands_arrive_unchanged_with_and_without_a_shared_window() {
    let mut rng = fastrand::Rng::with_seed(3);
    let mut sent: Vec<String> = [0, 5, 1023, 1024, 1025, 70_000, 2_000_000]
        .iter()
        .map(|&length| some_text(&mut rng, length))
        .collect();
    sent.extend((0..200).map(|_| {
        let length = rng.usize(..9000);
        some_text(&mut rng, length)
    }));
    // Output that does not shrink takes the encoder more than one round.
    sent.push((0..500_000).map(|_| rng.alphanumeric()).collect());
    for answer in ["", "; client_no_context_takeover"] {
        let mut outbound = Outbound::new(answered(answer).unwrap());
        let mut inflate = flate2::Decompress::new(false);
        for text in &sent {
            let message = outbound.encode(Message::Text(text.clone().into())).unwrap();
            match message {
                Message::Text(plain) => {
                    assert!(plain.len() < 1024);
                    assert_eq!(plain.as_str(), text);
                }
                Message::Frame(frame) => {
                    let header = frame.header();
                    assert!(header.rsv1 && header.is_final);
                    if !answer.is_empty() {
                        inflate.reset(false);
                    }
                    let inflated = inflate_message(&mut inflate, frame.payload());
                    assert!(inflated == text.as_bytes());
                }
                other => panic!("{other:?}"),
            }
        }
    }
    // A script sent again costs next to nothing.
    let mut outbound = Outbound::new(answered("").unwrap());
    let script: String = (0..20_000).map(|_| rng.alphanumeric()).collect();
    let sizes = [(); 2].map(|()| {
        let sent = outbound.encode(Message::Text(script.clone().into()));
        sent.unwrap().len()
    });
    assert!(sizes[1] < 500, "{sizes:?}");
    let ping = Message::Ping(vec![0; 2000].into());
    assert_eq!(outbound.encode(ping.clone()).unwrap(), ping);
}

fn inflate_message(inflate: &mut flate2::Decompress, payload: &[u8]) -> Vec<u8> {
    let packed = [payload, &[0, 0, 0xff, 0xff]].concat();
    let mut out = Vec::with_capacity(4 * 1024 * 1024);
    let start = inflate.total_in();
    loop {
        let before = (inflate.total_in(), out.len());
        let taken = usize::try_from(before.0 - start).unwrap();
        let sync = flate2::FlushDecompress::Sync;
        inflate
            .decompress_vec(&packed[taken..], &mut out, sync)
            .unwrap();
        if before == (inflate.total_in(), out.len()) {
            assert_eq!(taken, packed.len());
            return out;
        }
    }
}

fn answered(parameters: &str) -> Option<super::super::deflate::Agreed> {
    let answer = format!("permessage-deflate{parameters}");
    let headers = [(HEADER.parse().unwrap(), answer.parse().unwrap())];
    agreed(&headers.into_iter().collect()).unwrap()
}

#[test]
fn accepts_only_an_answer_that_fits_the_offer() {
    let agree = |answers: &[&str]| {
        let headers = answers
            .iter()
            .map(|answer| (HEADER.parse().unwrap(), answer.parse().unwrap()));
        agreed(&headers.collect())
    };
    assert_eq!(agree(&[]).unwrap(), None);
    for answer in [
        "permessage-deflate",
        "Permessage-Deflate; server_no_context_takeover ;client_no_context_takeover",
        "permessage-deflate; server_max_window_bits=\"10\"",
        "permessage-deflate; server_max_window_bits = 15",
    ] {
        assert!(agree(&[answer]).unwrap().is_some(), "{answer}");
    }
    for answers in [
        &[""][..],
        &["x-webkit-deflate-frame"],
        &["permessage-deflate; client_max_window_bits=15"],
        &["permessage-deflate; server_max_window_bits"],
        &["permessage-deflate; server_max_window_bits=16"],
        &["permessage-deflate; server_max_window_bits=08"],
        &["permessage-deflate; client_no_context_takeover=1"],
        &["permessage-deflate; client_no_context_takeover; client_no_context_takeover"],
        &["permessage-deflate; unknown"],
        &["permessage-deflate, permessage-deflate"],
        &["permessage-deflate", "permessage-deflate"],
    ] {
        assert!(agree(answers).is_err(), "{answers:?}");
    }
}

/// How [`tunnel`] treats a connection that offers compression.
#[derive(Clone, Copy, PartialEq)]
enum Offered {
    Accepted,
    Declined,
    Unanswered,
    Misanswered,
}

/// A fake Chrome whose upgrades take `delay`. Yields the socket and offer of
/// every connection made, after its handshake.
async fn tunnel(
    delay: Duration,
    offered: Offered,
) -> (String, mpsc::UnboundedReceiver<(TcpStream, bool)>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (accepted, connections) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(socket.read_u8().await.unwrap());
            }
            let request = String::from_utf8(request).unwrap();
            let header = |name: &str| {
                request.lines().find_map(|line| {
                    let (key, value) = line.split_once(": ")?;
                    key.eq_ignore_ascii_case(name).then_some(value)
                })
            };
            let offer = header(HEADER);
            assert!(matches!(offer, None | Some("permessage-deflate")));
            let extension = match offered {
                Offered::Accepted if offer.is_some() => {
                    "Sec-WebSocket-Extensions: permessage-deflate\r\n"
                }
                Offered::Misanswered if offer.is_some() => {
                    "Sec-WebSocket-Extensions: permessage-deflate; client_max_window_bits=9\r\n"
                }
                _ => "",
            };
            let accept = tokio_tungstenite::tungstenite::handshake::derive_accept_key(
                header("Sec-WebSocket-Key").unwrap().as_bytes(),
            );
            tokio::time::sleep(delay).await;
            if offered != Offered::Unanswered || offer.is_none() {
                let answer = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                     Connection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n{extension}\r\n"
                );
                socket.write_all(answer.as_bytes()).await.unwrap();
            }
            drop(accepted.send((socket, offer.is_some())));
        }
    });
    (format!("ws://{address}/devtools/browser/1"), connections)
}

/// The payload of the next client frame, and whether it is compressed.
async fn client_frame(socket: &mut TcpStream) -> (Vec<u8>, bool) {
    let (first, second) = (
        socket.read_u8().await.unwrap(),
        socket.read_u8().await.unwrap(),
    );
    let length = match second & 0x7f {
        126 => usize::from(socket.read_u16().await.unwrap()),
        127 => usize::try_from(socket.read_u64().await.unwrap()).unwrap(),
        short => usize::from(short),
    };
    let mut mask = [0; 4];
    socket.read_exact(&mut mask).await.unwrap();
    let mut payload = vec![0; length];
    socket.read_exact(&mut payload).await.unwrap();
    for (byte, mask) in payload.iter_mut().zip(mask.iter().cycle()) {
        *byte ^= mask;
    }
    (payload, first & 0x40 != 0)
}

const FAR: Duration = Duration::from_millis(200);

async fn connect(url: &str) -> Transport {
    let timeout = Duration::from_secs(20);
    Transport::connect(url, timeout, CommandFilter::AllowAll)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_distant_chrome_gets_compressed_commands_and_sends_compressed_replies() {
    let (url, mut connections) = tunnel(FAR, Offered::Accepted).await;
    let transport = connect(&url).await;
    assert!(!connections.recv().await.unwrap().1);
    let (mut peer, offer) = connections.recv().await.unwrap();
    assert!(offer);

    let (mut inflate, mut encoder) = (flate2::Decompress::new(false), Encoder::new());
    let text = some_text(&mut fastrand::Rng::with_seed(9), 300_000);
    for script in ["", &text] {
        let params = json!({"expression": script});
        let call = transport.send::<_, Value>("Runtime.evaluate", &params);
        let answer = async {
            let (payload, compressed) = client_frame(&mut peer).await;
            assert_eq!(compressed, !script.is_empty());
            let command = if compressed {
                assert!(payload.len() < script.len());
                inflate_message(&mut inflate, &payload)
            } else {
                payload
            };
            let command: Value = serde_json::from_slice(&command).unwrap();
            let reply = json!({"id":command["id"], "result":command["params"]}).to_string();
            let reply = frame(0xc1, &encoder.encode(reply.as_bytes()));
            peer.write_all(&reply).await.unwrap();
        };
        let (reply, ()) = tokio::join!(call, answer);
        assert_eq!(reply.unwrap()["expression"], script);
    }

    // The connection is lost in the middle of a compressed reply.
    let params = json!({});
    let call = transport.send::<_, Value>("Runtime.evaluate", &params);
    let cut = async {
        client_frame(&mut peer).await;
        let reply = frame(0xc1, &encoder.encode(text.as_bytes()));
        peer.write_all(&reply[..reply.len() / 2]).await.unwrap();
        drop(peer);
    };
    let (reply, ()) = tokio::join!(call, cut);
    assert_eq!(reply.unwrap_err().code(), crate::ErrorCode::Transport);
    transport.close().await.unwrap();
}

#[tokio::test]
async fn a_chrome_that_does_not_compress_is_used_as_it_is() {
    for offered in [Offered::Declined, Offered::Unanswered, Offered::Misanswered] {
        let (url, mut connections) = tunnel(FAR, offered).await;
        let transport = connect(&url).await;
        let (mut peer, offer) = connections.recv().await.unwrap();
        assert!(!offer);
        let params = json!({"expression": "x".repeat(5000)});
        let call = transport.send::<_, Value>("Runtime.evaluate", &params);
        let answer = async {
            let (command, compressed) = client_frame(&mut peer).await;
            assert!(!compressed);
            let command: Value = serde_json::from_slice(&command).unwrap();
            let reply = json!({"id":command["id"], "result":{"ok":true}}).to_string();
            peer.write_all(&frame(0x81, reply.as_bytes()))
                .await
                .unwrap();
        };
        let (reply, ()) = tokio::join!(call, answer);
        assert_eq!(reply.unwrap()["ok"], true);
        transport.close().await.unwrap();
    }
}

#[tokio::test]
async fn no_second_connection_to_an_owned_chrome_or_another_service() {
    let (url, mut connections) = tunnel(FAR, Offered::Accepted).await;
    let service = url.replace("/devtools/browser/1", "/?token=1");
    for (url, started) in [(&url, true), (&service, false)] {
        let stream = Transport::ws_connect(url, Duration::from_secs(20), started)
            .await
            .unwrap();
        assert!(!stream.get_ref().is_compressed());
        assert!(!connections.recv().await.unwrap().1);
        assert!(connections.try_recv().is_err());
    }
}
