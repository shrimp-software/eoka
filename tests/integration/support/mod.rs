use futures_util::{Sink, SinkExt, Stream, StreamExt, TryStreamExt};
use std::time::Duration;
use std::{
    collections::HashMap,
    future::Future,
    ops::RangeInclusive,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{watch, Semaphore},
};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

#[derive(Clone, Debug)]
pub struct Request {
    pub target: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
    /// Lower-cased header names in the order they were sent.
    pub header_names: Vec<String>,
}

pub struct Response {
    pub status: &'static str,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub body_gate: Option<Arc<Semaphore>>,
}

impl Response {
    pub fn html(body: &str) -> Self {
        Self {
            status: "200 OK",
            headers: vec![("Content-Type".into(), "text/html".into())],
            body: body.as_bytes().to_vec(),
            body_gate: None,
        }
    }
}

pub struct HttpFixture {
    pub url: String,
    task: tokio::task::JoinHandle<()>,
}

impl HttpFixture {
    pub async fn start<F, Fut>(handler: F) -> Self
    where
        F: Fn(Request) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            let mut clients = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (mut socket, _) = accepted.unwrap();
                        let handler = handler.clone();
                        clients.spawn(async move {
                            let mut bytes = Vec::new();
                            let mut buffer = [0; 4096];
                            while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                                let n = socket.read(&mut buffer).await.unwrap_or(0);
                                if n == 0 { return; }
                                bytes.extend_from_slice(&buffer[..n]);
                                assert!(bytes.len() < 65536, "fixture request too large");
                            }
                            let text = String::from_utf8_lossy(&bytes);
                            let target = text.split_whitespace().nth(1).unwrap().to_owned();
                            let headers: Vec<(String, String)> = text.split("\r\n").skip(1).filter_map(|line| {
                                line.split_once(':').map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
                            }).collect();
                            let header_names = headers.iter().map(|(name, _)| name.clone()).collect();
                            let headers: HashMap<String, String> = headers.into_iter().collect();
                            let body_start = bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                            let mut body = bytes.split_off(body_start);
                            let length = headers.get("content-length").map_or(0, |value| value.parse().unwrap());
                            while body.len() < length {
                                let n = socket.read(&mut buffer).await.unwrap_or(0);
                                if n == 0 { return; }
                                body.extend_from_slice(&buffer[..n]);
                            }
                            let response = handler(Request { target, headers, body, header_names }).await;
                            let mut headers = format!("HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n", response.status, response.body.len());
                            for (name, value) in response.headers { headers.push_str(&format!("{name}: {value}\r\n")); }
                            headers.push_str("\r\n");
                            if socket.write_all(headers.as_bytes()).await.is_err() { return; }
                            if let Some(gate) = response.body_gate {
                                let permit = gate.acquire().await.unwrap();
                                permit.forget();
                            }
                            let _ = socket.write_all(&response.body).await; // An aborted browser request may disconnect.
                        });
                    },
                    completed = clients.join_next(), if !clients.is_empty() => { completed.unwrap().unwrap(); },
                }
            }
        });
        Self { url, task }
    }
}

impl HttpFixture {
    pub fn port(&self) -> &str {
        self.url.rsplit(':').next().unwrap().trim_end_matches('/')
    }

    /// Serves `body` as HTML for every request.
    pub async fn html(body: &'static str) -> Self {
        Self::start(move |_| async move { Response::html(body) }).await
    }
}

impl Drop for HttpFixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A private temporary directory, removed on drop. Its name is short because
/// the path of Chrome's `SingletonSocket` under it must fit a Unix socket.
pub struct Directory(pub std::path::PathBuf);

impl Directory {
    pub fn new() -> Self {
        let path = std::env::temp_dir().join(format!("eoka-rt-{:08x}", fastrand::u32(..)));
        std::fs::create_dir(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// [`eoka::Browser::launch_with`] on the pinned test Chrome when one is
/// configured. A runner's own Chrome can be mid-update (macOS aborted it at
/// launch with an invalid code signature), so only tests of discovery itself
/// launch whatever Chrome is installed.
pub fn pinned(configure: impl FnOnce(&mut eoka::BrowserConfig)) -> eoka::Launch {
    eoka::Browser::launch_with(|c| {
        c.launch.chrome_path = std::env::var_os("EOKA_TEST_CHROME_PATH").map(Into::into);
        configure(c);
    })
}

/// Default (shipping) config, on the pinned test Chrome when one is configured.
pub async fn launch(configure: impl FnOnce(&mut eoka::BrowserConfig)) -> eoka::Browser {
    pinned(configure).await.unwrap()
}

/// [`browser`] with extra configuration.
pub async fn browser_with(configure: impl FnOnce(&mut eoka::BrowserConfig)) -> eoka::Browser {
    launch(|c| {
        c.cdp_timeout = Duration::from_secs(5);
        configure(c);
    })
    .await
}

/// Fixture config: a short CDP timeout.
pub async fn browser() -> eoka::Browser {
    browser_with(|_| {}).await
}

/// [`browser`] that resolves `*.test` to this machine and gives every site its
/// own renderer.
pub async fn site_isolated_browser() -> eoka::Browser {
    browser_with(|c| {
        c.launch.extra_args.extend([
            "--host-resolver-rules=MAP *.test 127.0.0.1".into(),
            "--no-proxy-server".into(),
            "--site-per-process".into(),
        ]);
    })
    .await
}

/// Waits until `tab` is gone: Chrome acknowledges a close before the target
/// is destroyed.
pub async fn wait_tab_gone(browser: &eoka::Browser, tab: &eoka::TargetId) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while browser.tabs().await.unwrap().iter().any(|t| t.id == *tab) {
        assert!(std::time::Instant::now() < deadline, "{tab} stayed open");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Drag right from (120, 120), on a straight track or freely.
pub async fn human_drag(
    human: &eoka::stealth::Human<'_>,
    horizontal: bool,
    distance: f64,
) -> eoka::Result<()> {
    if horizontal {
        human.drag_horizontal_by(120.0, 120.0, distance).await
    } else {
        human.drag_by(120.0, 120.0, distance).await
    }
}

/// Send `Network.enable` (`true`) or `Network.disable` straight to the page's session.
pub async fn set_network_domain(page: &eoka::Page, enabled: bool) {
    let (method, params) = if enabled {
        (
            "Network.enable",
            serde_json::json!({"maxPostDataSize": 65536}),
        )
    } else {
        ("Network.disable", serde_json::json!({}))
    };
    let _: serde_json::Value = page.session().send(method, &params).await.unwrap();
}

/// A relay to Chrome's debugging socket that holds every message back for a
/// while in each direction, in order, as a distant browser does. It counts the
/// key events sent to Chrome, can withhold Chrome's answers, and can be cut.
pub struct Relay {
    pub endpoint: String,
    traffic: Arc<watch::Sender<Traffic>>,
    connections: Arc<Mutex<Vec<tokio::task::AbortHandle>>>,
    accept: tokio::task::JoinHandle<()>,
}

struct Traffic {
    /// Key events eoka has sent.
    keys: usize,
    /// How many of them it takes for eoka to get no more answers.
    withhold_at: usize,
}

impl Relay {
    /// Relay to `upstream`, a `ws://` URL. Each message takes a time within
    /// `delay`, which has one value when both ends are the same.
    pub async fn start(upstream: &str, delay: RangeInclusive<Duration>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut parts: Vec<_> = upstream.split('/').map(str::to_owned).collect();
        parts[2] = listener.local_addr().unwrap().to_string();
        let connections = Arc::new(Mutex::new(Vec::new()));
        let traffic = Arc::new(watch::Sender::new(Traffic {
            keys: 0,
            withhold_at: usize::MAX,
        }));
        let accept = tokio::spawn({
            let (connections, traffic) = (connections.clone(), traffic.clone());
            let upstream = upstream.to_owned();
            async move {
                while let Ok((client, _)) = listener.accept().await {
                    let (upstream, traffic, delay) =
                        (upstream.clone(), traffic.clone(), delay.clone());
                    let task = tokio::spawn(async move {
                        let client = tokio_tungstenite::accept_async(client).await.unwrap();
                        let (chrome, _) = tokio_tungstenite::connect_async(upstream).await.unwrap();
                        let (to_client, from_client) = client.split();
                        let (to_chrome, from_chrome) = chrome.split();
                        let from_client = from_client.inspect_ok(|message| {
                            if message
                                .to_text()
                                .is_ok_and(|m| m.contains("Input.dispatchKeyEvent"))
                            {
                                traffic.send_modify(|traffic| traffic.keys += 1);
                            }
                        });
                        tokio::select! {
                            () = delayed(from_client, to_chrome, delay.clone(), None) => {}
                            () = delayed(from_chrome, to_client, delay, Some(&traffic)) => {}
                        }
                    });
                    connections.lock().unwrap().push(task.abort_handle());
                }
            }
        });
        Self {
            endpoint: parts.join("/"),
            traffic,
            connections,
            accept,
        }
    }

    /// From the `keys`th key event on, eoka gets no answers.
    pub fn withhold_answers_at(&self, keys: usize) {
        self.traffic
            .send_modify(|traffic| traffic.withhold_at = keys);
    }

    /// Waits until eoka has sent `keys` key events.
    pub async fn sent(&self, keys: usize) {
        let mut traffic = self.traffic.subscribe();
        let sent = traffic.wait_for(|traffic| traffic.keys >= keys);
        let sent = tokio::time::timeout(Duration::from_secs(20), sent).await;
        assert!(
            sent.is_ok(),
            "eoka sent {} key events, not {keys}",
            self.traffic.borrow().keys
        );
    }

    /// Drop every relayed connection, as a network failure would.
    pub fn cut(&self) {
        self.accept.abort();
        for connection in self.connections.lock().unwrap().drain(..) {
            connection.abort();
        }
    }
}

/// Passes messages on in order, each after a time within `delay`.
async fn delayed(
    mut from: impl Stream<Item = Result<Message, WsError>> + Unpin,
    mut to: impl Sink<Message, Error = WsError> + Unpin,
    delay: RangeInclusive<Duration>,
    answers: Option<&watch::Sender<Traffic>>,
) {
    let (queue, mut due) = tokio::sync::mpsc::unbounded_channel();
    let read = async move {
        let mut random = fastrand::Rng::with_seed(7);
        let (least, most) = (*delay.start(), *delay.end());
        while let Some(Ok(message)) = from.next().await {
            let delay = least + most.saturating_sub(least).mul_f64(random.f64());
            if queue
                .send((tokio::time::Instant::now() + delay, message))
                .is_err()
            {
                break;
            }
        }
    };
    let write = async move {
        while let Some((at, message)) = due.recv().await {
            tokio::time::sleep_until(at).await;
            if let Some(traffic) = answers {
                let mut traffic = traffic.subscribe();
                let open = traffic.wait_for(|traffic| traffic.keys < traffic.withhold_at);
                drop(open.await);
            }
            if to.send(message).await.is_err() {
                break;
            }
        }
    };
    tokio::join!(read, write);
}
