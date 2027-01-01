//! A loopback CDP endpoint for third-party clients (Playwright, Puppeteer,
//! Browser Use, ...) in front of an eoka-launched Chrome.
//!
//! Each client connection gets its own upstream WebSocket to Chrome, so ids
//! never collide with eoka's own transport. `/json/version` and `/json/list`
//! are answered with URLs that point back at the proxy.
//!
//! Security: the listener binds to 127.0.0.1 only, requests must use a
//! loopback `Host` (anti DNS rebinding) and upgrades with a browser `Origin`
//! header are refused, so a web page cannot drive the browser through the
//! proxy. WebSocket paths carry a random token, which `/json/version` hands
//! to any local process, as Chrome's own port does: local processes are
//! trusted.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use super::transport::ws_config;
use crate::util::LockExt;

mod runtime;
use tokio::task::{JoinHandle, JoinSet};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::error::{Error, Result};

const HEADER_LIMIT: usize = 16 * 1024;
const HEADER_TIMEOUT: Duration = Duration::from_secs(5);

/// Options for [`crate::Browser::serve_cdp`].
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct CdpProxyOptions {
    /// Append one JSON line per CDP message (direction, kind, id, method,
    /// session) to this file. Parameters and results are never logged.
    pub log_path: Option<PathBuf>,
    /// Whether client pages get eoka's identity, or traffic passes unchanged.
    pub mode: ProxyMode,
}

/// What the proxy does to client traffic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProxyMode {
    /// Give pages a client opens eoka's identity (fingerprint, evasions),
    /// strip `sourceURL` markers, and handle `Runtime.enable` as `runtime`
    /// says. The default, with [`RuntimeMode::Emulate`].
    Stealth {
        /// How client `Runtime.enable` calls are handled.
        runtime: RuntimeMode,
    },
    /// Forward traffic unchanged: no fingerprint setup on client pages, no
    /// `sourceURL` stripping, and `Runtime.enable` reaches Chrome.
    PassThrough,
}

impl Default for ProxyMode {
    fn default() -> Self {
        Self::Stealth {
            runtime: RuntimeMode::default(),
        }
    }
}

/// Handling of a client's `Runtime.enable`, which makes Chrome serialize
/// console arguments in a way pages can detect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum RuntimeMode {
    /// Forward it to Chrome unchanged: console and exception events work,
    /// but pages can detect it.
    Forward,
    /// Answer it locally and synthesize the execution-context events
    /// Playwright and Puppeteer wait for. Console and exception events are
    /// not delivered. The default.
    #[default]
    Emulate,
}

/// Attaches eoka's own session to a page a client opened and gives it
/// eoka's identity (fingerprint, evasions), so the page keeps it after the
/// client disconnects. Does nothing when eoka already
/// owns the target or it is not a page. The flag says whether the page has
/// not loaded yet. A failed setup is undone, so a later attach can retry.
pub(crate) type Adopter =
    Arc<dyn Fn(String, bool) -> futures_util::future::BoxFuture<'static, Result<()>> + Send + Sync>;

/// Gives eoka's own session on a tab the device metrics a client set there:
/// the parameters of its `Emulation.setDeviceMetricsOverride`, or `None` when
/// it cleared them (eoka's own viewport again). Chrome keeps metrics per
/// session and re-applies each session's when a cross-site navigation swaps
/// the frame host, so a different override on eoka's session would replace
/// the client's viewport while the client's screenshots kept its size.
pub(crate) type ViewportMirror = Arc<
    dyn Fn(String, Option<Value>) -> futures_util::future::BoxFuture<'static, Result<()>>
        + Send
        + Sync,
>;

/// Gives a page the timezone a client asked for (`None`: eoka's own again), on
/// the session of eoka that holds its timezone. Chrome lets one session alone
/// set a renderer's timezone and refuses the client, which Playwright does not
/// report.
pub(crate) type TimezoneSetter = Arc<
    dyn Fn(String, Option<String>) -> futures_util::future::BoxFuture<'static, Result<()>>
        + Send
        + Sync,
>;

/// Hears of a context that a client opens (`true`) or closes, by
/// `browserContextId`, before the client has the reply.
pub(crate) type ContextTracker = Arc<dyn Fn(&str, bool) + Send + Sync>;

/// What eoka does to the pages a client drives.
#[derive(Clone)]
pub(crate) struct PageHooks {
    pub(crate) adopt: Adopter,
    pub(crate) viewport: ViewportMirror,
    pub(crate) timezone: TimezoneSetter,
    pub(crate) context: ContextTracker,
}

/// Upper bound on holding a client's commands while eoka sets up its page.
const ADOPT_TIMEOUT: Duration = Duration::from_secs(10);

/// A running loopback CDP endpoint. Dropping it stops the listener and
/// closes every proxied client connection.
#[derive(Debug)]
pub struct CdpProxy {
    ws_url: String,
    http_url: String,
    task: JoinHandle<()>,
}

impl CdpProxy {
    /// Browser-level WebSocket URL, for `connectOverCDP`, `puppeteer.connect`
    /// (`browserWSEndpoint`) or Browser Use's `cdp_url`.
    pub fn ws_url(&self) -> &str {
        &self.ws_url
    }

    /// HTTP base URL serving `/json/version` and `/json/list`.
    pub fn http_url(&self) -> &str {
        &self.http_url
    }

    /// Stop the listener and every proxied connection.
    pub fn close(self) {}
}

impl Drop for CdpProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Shared {
    upstream_host: String,
    upstream_port: u16,
    upstream_browser_path: String,
    token: String,
    port: u16,
    log: Option<mpsc::Sender<String>>,
    started: Instant,
    pages: Option<PageHooks>,
    /// No adoption, rewriting or emulation, so page-level endpoints are allowed.
    pass_through: bool,
    /// Per-endpoint name for Playwright's `UtilityScript` class, which
    /// otherwise shows in page-visible stack frames; random so it is no
    /// signature of its own.
    utility_alias: String,
    runtime: RuntimeMode,
}

pub(crate) async fn serve(
    browser_endpoint: &str,
    options: CdpProxyOptions,
    pages: Option<PageHooks>,
) -> Result<CdpProxy> {
    let rest = browser_endpoint
        .strip_prefix("ws://")
        .ok_or_else(|| Error::invalid_argument("CDP proxy needs a ws:// browser endpoint"))?;
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let (host, port) = authority
        .rsplit_once(':')
        .and_then(|(h, p)| Some((h.trim_matches(['[', ']']).to_owned(), p.parse().ok()?)))
        .ok_or_else(|| Error::invalid_argument("CDP proxy cannot parse the browser endpoint"))?;
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| Error::transport_io("bind CDP proxy", e))?;
    let local = listener
        .local_addr()
        .map_err(|e| Error::transport_io("CDP proxy address", e))?;
    let token = random_token()?;
    let log = match options.log_path {
        Some(path) => Some(spawn_logger(&path)?),
        None => None,
    };
    let shared = Arc::new(Shared {
        upstream_host: host,
        upstream_port: port,
        upstream_browser_path: path.to_owned(),
        token,
        port: local.port(),
        log,
        started: Instant::now(),
        pages: match options.mode {
            ProxyMode::PassThrough => None,
            ProxyMode::Stealth { .. } => pages,
        },
        pass_through: options.mode == ProxyMode::PassThrough,
        utility_alias: identifier_alias(),
        runtime: match options.mode {
            ProxyMode::PassThrough => RuntimeMode::Forward,
            ProxyMode::Stealth { runtime } => runtime,
        },
    });
    let ws_url = shared.proxy_ws(&shared.upstream_browser_path);
    let http_url = format!("http://127.0.0.1:{}", local.port());
    let task = tokio::spawn(accept_loop(listener, shared));
    Ok(CdpProxy {
        ws_url,
        http_url,
        task,
    })
}

impl Shared {
    /// Tell the [`ContextTracker`] of the context that `params` names, if any.
    fn track_context(&self, params: &Value, open: bool) {
        if let (Some(pages), Some(id)) = (&self.pages, params["browserContextId"].as_str()) {
            (pages.context)(id, open);
        }
    }

    fn proxy_ws(&self, upstream_path: &str) -> String {
        format!(
            "ws://127.0.0.1:{}/{}{}",
            self.port, self.token, upstream_path
        )
    }

    fn log(&self, mut line: Value) {
        if let Some(log) = &self.log {
            line["t"] = u64::try_from(self.started.elapsed().as_millis())
                .unwrap_or(u64::MAX)
                .into();
            let _ = log.try_send(line.to_string());
        }
    }
}

fn spawn_logger(path: &std::path::Path) -> Result<mpsc::Sender<String>> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| Error::transport_io("open CDP proxy log", e))?;
    let (sender, mut receiver) = mpsc::channel::<String>(65_536);
    std::thread::spawn(move || {
        use std::io::Write;
        let mut file = std::io::BufWriter::new(file);
        while let Some(line) = receiver.blocking_recv() {
            if writeln!(file, "{line}")
                .and_then(|()| file.flush())
                .is_err()
            {
                break;
            }
        }
    });
    Ok(sender)
}

fn random_token() -> Result<String> {
    let mut bytes = [0u8; 16];
    #[cfg(unix)]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut bytes))
            .map_err(|e| Error::transport_io("read /dev/urandom", e))?;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Cryptography::{
            BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        };
        // SAFETY: a null algorithm handle with the system-preferred flag
        // fills exactly `bytes.len()` bytes of the live buffer.
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                bytes.as_mut_ptr(),
                16,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status != 0 {
            return Err(Error::transport(format!(
                "BCryptGenRandom failed with NTSTATUS {status:#x}"
            )));
        }
    }
    Ok(crate::util::hex(&bytes))
}

async fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    let mut connections = JoinSet::new();
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                // Persistent errors (EMFILE) would otherwise spin.
                tracing::debug!("CDP proxy accept failed: {error}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        while connections.try_join_next().is_some() {}
        let shared = Arc::clone(&shared);
        connections.spawn(async move {
            if let Err(error) = handle(stream, &shared).await {
                tracing::debug!("CDP proxy connection ended: {error}");
            }
        });
    }
}

struct Request {
    path: String,
    host: Option<String>,
    origin: Option<String>,
    upgrade: bool,
    head_len: usize,
}

async fn read_head(stream: &TcpStream) -> Result<Request> {
    let deadline = tokio::time::Instant::now() + HEADER_TIMEOUT;
    let mut buffer = vec![0u8; HEADER_LIMIT];
    loop {
        let n = tokio::time::timeout_at(deadline, stream.peek(&mut buffer))
            .await
            .map_err(|_| Error::transport("CDP proxy request header timed out"))?
            .map_err(|e| Error::transport_io("CDP proxy read", e))?;
        if n == 0 {
            return Err(Error::transport("CDP proxy client closed"));
        }
        if let Some(end) = super::discover::find_double_crlf(&buffer[..n]) {
            return parse_head(&buffer[..end], end + 4);
        }
        if n == HEADER_LIMIT {
            return Err(Error::transport("CDP proxy request header too large"));
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn parse_head(head: &[u8], head_len: usize) -> Result<Request> {
    let text = std::str::from_utf8(head).map_err(|_| Error::transport("non-UTF-8 request"))?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split(' ');
    let (Some("GET"), Some(path)) = (parts.next(), parts.next()) else {
        return Err(Error::transport("CDP proxy accepts only GET"));
    };
    let mut request = Request {
        path: path.to_owned(),
        host: None,
        origin: None,
        upgrade: false,
        head_len,
    };
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "host" => request.host = Some(value.to_owned()),
            "origin" => request.origin = Some(value.to_owned()),
            "upgrade" => request.upgrade = value.eq_ignore_ascii_case("websocket"),
            _ => {}
        }
    }
    Ok(request)
}

fn loopback_host(host: Option<&str>) -> bool {
    let Some(host) = host else { return false };
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name,
        _ => host,
    };
    matches!(name, "127.0.0.1" | "localhost" | "[::1]")
}

async fn respond(mut stream: TcpStream, head_len: usize, status: &str, body: &str) -> Result<()> {
    use tokio::io::AsyncReadExt;
    let mut discard = vec![0u8; head_len];
    let _ = stream.read_exact(&mut discard).await;
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json; charset=UTF-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(response.as_bytes())
        .await
        .map_err(|e| Error::transport_io("CDP proxy write", e))?;
    let _ = stream.shutdown().await;
    Ok(())
}

/// Refuse a request (wrong host, token or origin) with an empty 403.
async fn forbid(stream: TcpStream, head_len: usize) -> Result<()> {
    respond(stream, head_len, "403 Forbidden", "{}").await
}

async fn handle(stream: TcpStream, shared: &Arc<Shared>) -> Result<()> {
    let request = read_head(&stream).await?;
    if !loopback_host(request.host.as_deref()) {
        shared.log(serde_json::json!({"kind":"refused","reason":"host","path":request.path}));
        return forbid(stream, request.head_len).await;
    }
    let token_prefix = format!("/{}", shared.token);
    let path = request.path.strip_prefix(&token_prefix).map(str::to_owned);
    if request.upgrade {
        // Page-level endpoints would bypass adoption and Runtime emulation,
        // which key on the browser connection's sessions.
        let allowed = if shared.pass_through {
            "/devtools/"
        } else {
            "/devtools/browser/"
        };
        let Some(upstream_path) = path.filter(|p| p.starts_with(allowed)) else {
            shared.log(serde_json::json!({"kind":"refused","reason":"token"}));
            return forbid(stream, request.head_len).await;
        };
        if request.origin.is_some() {
            shared.log(
                serde_json::json!({"kind":"refused","reason":"origin","origin":request.origin}),
            );
            return forbid(stream, request.head_len).await;
        }
        return proxy_ws(stream, shared, &upstream_path).await;
    }
    let path = path.unwrap_or_else(|| request.path.clone());
    let route = path.trim_end_matches('/');
    let body = match route.split('?').next().unwrap_or_default() {
        "/json/version" => rewrite_json(shared, "/json/version").await?,
        "/json" | "/json/list" => rewrite_json(shared, "/json/list").await?,
        _ => return respond(stream, request.head_len, "404 Not Found", "{}").await,
    };
    respond(stream, request.head_len, "200 OK", &body).await
}

async fn rewrite_json(shared: &Shared, path: &'static str) -> Result<String> {
    let (host, port) = (shared.upstream_host.clone(), shared.upstream_port);
    let text = tokio::task::spawn_blocking(move || super::discover::http_get(&host, port, path))
        .await
        .map_err(|_| Error::transport("CDP proxy discovery task failed"))??;
    let mut value: Value =
        serde_json::from_str(&text).map_err(|e| Error::decode(format!("{path}: {e}")))?;
    let pages_allowed = shared.pass_through;
    let rewrite = |entry: &mut Value| {
        if let Some(url) = entry.get("webSocketDebuggerUrl").and_then(Value::as_str) {
            if let Some(path) = url.find("/devtools/").and_then(|index| url.get(index..)) {
                if path.starts_with("/devtools/browser/") || pages_allowed {
                    entry["webSocketDebuggerUrl"] = shared.proxy_ws(path).into();
                } else if let Some(object) = entry.as_object_mut() {
                    object.remove("webSocketDebuggerUrl");
                }
            }
        }
        if let Some(object) = entry.as_object_mut() {
            object.remove("devtoolsFrontendUrl");
        }
    };
    match &mut value {
        Value::Array(entries) => entries.iter_mut().for_each(rewrite),
        entry => rewrite(entry),
    }
    Ok(value.to_string())
}

/// Client messages held per session while eoka adopts that session's page.
/// A session is held while it has an entry.
type Held = Arc<std::sync::Mutex<HashMap<String, Vec<Message>>>>;

/// Strings keyed by client command id: a command's method (for the log), or
/// the target a client `Target.attachToTarget` names.
type ByCommandId = Arc<std::sync::Mutex<HashMap<u64, String>>>;

/// The target of each client page session eoka set up, by session id.
type PageTargets = Arc<std::sync::Mutex<HashMap<String, String>>>;

/// Client device-metrics commands on those sessions, by command id: the
/// target and the metrics (`None` for a clear), mirrored once Chrome accepts
/// them. See [`ViewportMirror`].
type MetricsCommands = Arc<std::sync::Mutex<HashMap<u64, (String, Option<Value>)>>>;

/// Client timezone commands on those sessions, by command id: the target and
/// the timezone (`None` for a clear). See [`TimezoneSetter`].
type TimezoneCommands = Arc<std::sync::Mutex<HashMap<u64, (String, Option<String>)>>>;

/// The target and timezone of a client timezone command on a page eoka set up,
/// if `command` is one.
fn timezone_command(command: &Value, pages: &PageTargets) -> Option<(u64, String, Option<String>)> {
    if command["method"] != "Emulation.setTimezoneOverride" {
        return None;
    }
    let target = pages
        .lock_unpoisoned()
        .get(command["sessionId"].as_str()?)?
        .clone();
    let timezone = command["params"]["timezoneId"].as_str()?;
    let timezone = (!timezone.is_empty()).then(|| timezone.to_owned());
    Some((command["id"].as_u64()?, target, timezone))
}

/// The target and metrics of a client device-metrics command on a page eoka
/// set up, if `command` is one.
fn metrics_command(command: &Value, pages: &PageTargets) -> Option<(u64, String, Option<Value>)> {
    let metrics = match command["method"].as_str()? {
        "Emulation.setDeviceMetricsOverride" => Some(command["params"].clone()),
        "Emulation.clearDeviceMetricsOverride" => None,
        _ => return None,
    };
    let target = pages
        .lock_unpoisoned()
        .get(command["sessionId"].as_str()?)?
        .clone();
    Some((command["id"].as_u64()?, target, metrics))
}

/// Chrome-to-client messages queued per connection; a slow client slows the
/// upstream reader instead of growing the queue.
const CLIENT_QUEUE: usize = 1024;
/// How long queued replies and close frames get to drain once one side ends.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

/// Complete a client's handshake. Both sockets send at once (`TCP_NODELAY`):
/// clients and Chrome write small messages back to back, and with Nagle's
/// algorithm each waits about 40 ms for the peer's delayed acknowledgement of
/// the one before.
async fn accept_client(stream: TcpStream) -> Result<WebSocketStream<TcpStream>> {
    stream
        .set_nodelay(true)
        .map_err(|e| Error::transport_io("CDP proxy client socket", e))?;
    tokio_tungstenite::accept_async_with_config(stream, Some(ws_config()))
        .await
        .map_err(|e| Error::transport(format!("CDP proxy handshake: {e}")))
}

/// Open a client's own connection to Chrome.
async fn connect_upstream(
    shared: &Shared,
    path: &str,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>> {
    let url = format!(
        "ws://{}{path}",
        super::discover::host_port(&shared.upstream_host, shared.upstream_port)
    );
    let disable_nagle = true;
    let (upstream, _) =
        tokio_tungstenite::connect_async_with_config(&url, Some(ws_config()), disable_nagle)
            .await
            .map_err(|e| Error::transport(format!("CDP proxy upstream: {e}")))?;
    Ok(upstream)
}

#[expect(clippy::too_many_lines, reason = "one select loop over both sockets")]
async fn proxy_ws(stream: TcpStream, shared: &Arc<Shared>, upstream_path: &str) -> Result<()> {
    let client = accept_client(stream).await?;
    let upstream = connect_upstream(shared, upstream_path).await?;
    let connection = fastrand::u32(..);
    shared.log(serde_json::json!({"kind":"open","conn":connection,"path":upstream_path}));
    let (mut client_tx, mut client_rx) = client.split();
    let (mut upstream_tx, mut upstream_rx) = upstream.split();
    let (to_client, mut client_queue) = mpsc::channel::<Message>(CLIENT_QUEUE);
    // Client-to-Chrome traffic is commands, which Chrome reads promptly; the
    // client cannot outrun its own replies.
    let (to_upstream, mut upstream_queue) = mpsc::unbounded_channel::<Message>();
    let own = runtime::Own::new(to_upstream.clone());
    let emulator = (shared.runtime == RuntimeMode::Emulate)
        .then(|| runtime::Emulator::new(Arc::clone(&own), to_client.clone()));
    let methods: ByCommandId = Arc::default();
    // Client `Target.attachToTarget` ids, to adopt the target its reply names.
    let attaches: ByCommandId = Arc::default();
    let held: Held = Arc::default();
    let page_targets: PageTargets = Arc::default();
    let metrics_commands: MetricsCommands = Arc::default();
    let timezone_commands: TimezoneCommands = Arc::default();
    let mut writers = JoinSet::new();
    let log_shared = Arc::clone(shared);
    writers.spawn(async move {
        while let Some(message) = client_queue.recv().await {
            let close = message.is_close();
            if let Message::Text(text) = &message {
                log_to_client(&log_shared, connection, text);
            }
            if client_tx.send(message).await.is_err() || close {
                break;
            }
        }
    });
    writers.spawn(async move {
        while let Some(message) = upstream_queue.recv().await {
            let close = message.is_close();
            if upstream_tx.send(message).await.is_err() || close {
                break;
            }
        }
    });
    let mut readers = JoinSet::new();
    {
        let shared = Arc::clone(shared);
        let methods = Arc::clone(&methods);
        let attaches = Arc::clone(&attaches);
        let held = Arc::clone(&held);
        let to_upstream = to_upstream.clone();
        let emulator = emulator.clone();
        let page_targets = Arc::clone(&page_targets);
        let metrics_commands = Arc::clone(&metrics_commands);
        let timezone_commands = Arc::clone(&timezone_commands);
        readers.spawn(async move {
            while let Some(Ok(mut message)) = client_rx.next().await {
                let close = message.is_close();
                if let Message::Text(text) = &message {
                    if let Ok(value) = serde_json::from_str::<Value>(text) {
                        if let Some(emulator) = &emulator {
                            if let runtime::Client::Answered = emulator.on_client(&value).await {
                                continue;
                            }
                        }
                        log_command(&shared, connection, &value, &methods);
                        if let Some((id, target, metrics)) = metrics_command(&value, &page_targets)
                        {
                            metrics_commands
                                .lock_unpoisoned()
                                .insert(id, (target, metrics));
                        }
                        if let Some((id, target, timezone)) =
                            timezone_command(&value, &page_targets)
                        {
                            timezone_commands
                                .lock_unpoisoned()
                                .insert(id, (target, timezone));
                        }
                        if value["method"] == "Target.disposeBrowserContext" {
                            shared.track_context(&value["params"], false);
                        }
                        if value["method"] == "Target.attachToTarget" {
                            if let (Some(id), Some(target)) =
                                (value["id"].as_u64(), value["params"]["targetId"].as_str())
                            {
                                attaches.lock_unpoisoned().insert(id, target.to_owned());
                            }
                        }
                        if !shared.pass_through {
                            if let Some(rewritten) = strip_source_url(&value, &shared.utility_alias)
                            {
                                message = Message::text(rewritten);
                            }
                        }
                        if let Some(session) = value["sessionId"].as_str() {
                            match hold(&held, session, message) {
                                Some(free) => message = free,
                                None => continue,
                            }
                        }
                    }
                }
                if to_upstream.send(message).is_err() || close {
                    break;
                }
            }
        });
    }
    {
        let shared = Arc::clone(shared);
        let to_client = to_client.clone();
        let emulator = emulator.clone();
        readers.spawn(async move {
            while let Some(Ok(mut message)) = upstream_rx.next().await {
                let close = message.is_close();
                let mut observed = None;
                if let Message::Text(text) = &message {
                    if let Ok(value) = serde_json::from_str::<Value>(text) {
                        if own.take(&value) {
                            continue;
                        }
                        if value["method"] == "Target.attachedToTarget" {
                            let params = &value["params"];
                            if params["targetInfo"]["type"] == "page" {
                                if let (Some(session), Some(target)) = (
                                    params["sessionId"].as_str(),
                                    params["targetInfo"]["targetId"].as_str(),
                                ) {
                                    let fresh = params["waitingForDebugger"] == true;
                                    adopt(
                                        &shared,
                                        &held,
                                        &page_targets,
                                        &to_upstream,
                                        session,
                                        target,
                                        fresh,
                                    );
                                }
                            }
                        } else if value["method"] == "Target.detachedFromTarget" {
                            if let Some(session) = value["params"]["sessionId"].as_str() {
                                page_targets.lock_unpoisoned().remove(session);
                            }
                        } else if let Some(id) = value["id"].as_u64() {
                            // Only `Target.createBrowserContext` replies with one.
                            shared.track_context(&value["result"], true);
                            let target = attaches.lock_unpoisoned().remove(&id);
                            if let (Some(target), Some(session)) =
                                (target, value["result"]["sessionId"].as_str())
                            {
                                adopt(
                                    &shared,
                                    &held,
                                    &page_targets,
                                    &to_upstream,
                                    session,
                                    &target,
                                    false,
                                );
                            }
                            let metrics = metrics_commands.lock_unpoisoned().remove(&id);
                            if let (Some((target, metrics)), None) = (metrics, value.get("error")) {
                                // Before the reply, so the client's next
                                // command sees one viewport on both sessions.
                                mirror_viewport(&shared, target, metrics).await;
                            }
                            let timezone = timezone_commands.lock_unpoisoned().remove(&id);
                            if let Some((target, timezone)) = timezone {
                                // A clear is accepted but leaves eoka's as it is.
                                let wanted = timezone.is_none() || value.get("error").is_some();
                                if wanted && set_timezone(&shared, target, timezone).await {
                                    message = Message::text(runtime::empty_reply(&value));
                                }
                            }
                        }
                        log_upstream(&shared, connection, &value, &methods);
                        observed = Some(value);
                    }
                }
                if let (Some(emulator), Some(value)) = (&emulator, &observed) {
                    emulator.before_upstream(value).await;
                }
                if to_client.send(message).await.is_err() || close {
                    break;
                }
                if let (Some(emulator), Some(value)) = (&emulator, &observed) {
                    emulator.on_upstream(value).await;
                }
            }
        });
    }
    drop(to_client);
    readers.join_next().await;
    // A reader forwards the close frame it saw; let the writers send it and
    // anything queued before it.
    let _ = tokio::time::timeout(DRAIN_TIMEOUT, async {
        while writers.join_next().await.is_some() {}
    })
    .await;
    if let Some(emulator) = &emulator {
        emulator.shutdown();
    }
    shared.log(serde_json::json!({"kind":"close","conn":connection}));
    Ok(())
}

/// Queue a client message while its session is held; give it back otherwise.
fn hold(held: &Held, session: &str, message: Message) -> Option<Message> {
    match held.lock_unpoisoned().get_mut(session) {
        Some(queue) => {
            queue.push(message);
            None
        }
        None => Some(message),
    }
}

/// Start adopting a client's page and hold that session's client commands
/// until it is done (at most [`ADOPT_TIMEOUT`]), so eoka's setup lands before
/// the client releases or navigates the page. Other sessions are not held.
fn adopt(
    shared: &Arc<Shared>,
    held: &Held,
    page_targets: &PageTargets,
    to_upstream: &mpsc::UnboundedSender<Message>,
    session: &str,
    target: &str,
    fresh: bool,
) {
    let Some(adopter) = shared.pages.as_ref().map(|pages| Arc::clone(&pages.adopt)) else {
        return;
    };
    page_targets
        .lock_unpoisoned()
        .insert(session.to_owned(), target.to_owned());
    {
        let mut held = held.lock_unpoisoned();
        if held.contains_key(session) {
            return;
        }
        held.insert(session.to_owned(), Vec::new());
    }
    let (shared, held, to_upstream, session) = (
        Arc::clone(shared),
        Arc::clone(held),
        to_upstream.clone(),
        session.to_owned(),
    );
    // The setup itself runs to completion (each step has the CDP timeout) and
    // undoes itself on failure; only the client's wait is bounded.
    let mut setup = tokio::spawn(adopter(target.to_owned(), fresh));
    let target = target.to_owned();
    tokio::spawn(async move {
        let failure = match tokio::time::timeout(ADOPT_TIMEOUT, &mut setup).await {
            Ok(Ok(Ok(()))) => None,
            Ok(Ok(Err(error))) => Some(error.to_string()),
            Ok(Err(_)) => Some("setup task failed".to_owned()),
            Err(_) => Some("timed out".to_owned()),
        };
        if let Some(error) = failure {
            tracing::debug!("CDP proxy could not set up page {target}: {error}");
            shared.log(serde_json::json!({"kind":"adopt-error","error":error}));
        }
        // Release in order, under the lock the client reader checks.
        let mut held = held.lock_unpoisoned();
        for message in held.remove(&session).unwrap_or_default() {
            let _ = to_upstream.send(message);
        }
    });
}

/// Run the [`ViewportMirror`] for a client's accepted device-metrics command.
async fn mirror_viewport(shared: &Shared, target: String, metrics: Option<Value>) {
    let Some(mirror) = shared
        .pages
        .as_ref()
        .map(|pages| Arc::clone(&pages.viewport))
    else {
        return;
    };
    if let Err(error) = mirror(target, metrics).await {
        tracing::debug!("CDP proxy could not mirror a client viewport: {error}");
        shared.log(serde_json::json!({"kind":"viewport-error","error":error.to_string()}));
    }
}

/// Run the [`TimezoneSetter`] for a client; whether the page has the timezone.
async fn set_timezone(shared: &Shared, target: String, timezone: Option<String>) -> bool {
    let Some(set) = shared
        .pages
        .as_ref()
        .map(|pages| Arc::clone(&pages.timezone))
    else {
        return false;
    };
    match set(target, timezone).await {
        Ok(()) => true,
        Err(error) => {
            tracing::debug!("CDP proxy could not set a client timezone: {error}");
            shared.log(serde_json::json!({"kind":"timezone-error","error":error.to_string()}));
            false
        }
    }
}

/// A short identifier that looks like minified code: a letter, then letters
/// or digits.
fn identifier_alias() -> String {
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    const REST: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut alias = String::new();
    alias.push(char::from(LETTERS[fastrand::usize(..LETTERS.len())]));
    for _ in 0..3 {
        alias.push(char::from(REST[fastrand::usize(..REST.len())]));
    }
    alias
}

/// Remove `//# sourceURL=...` markers (Puppeteer's `pptr:`) and rename
/// Playwright's `UtilityScript`, which a page can read from `Error().stack`.
fn strip_source_url(value: &Value, alias: &str) -> Option<String> {
    let field = match value["method"].as_str()? {
        "Runtime.evaluate" => "expression",
        "Runtime.callFunctionOn" => "functionDeclaration",
        _ => return None,
    };
    let source = value["params"][field].as_str()?;
    let marker = source.contains("//# sourceURL=");
    let utility = source.contains("UtilityScript") && !source.contains(alias);
    if !marker && !utility {
        return None;
    }
    let mut rewritten: String = if marker {
        source
            .split_inclusive('\n')
            .filter(|line| !line.trim_start().starts_with("//# sourceURL="))
            .collect()
    } else {
        source.to_owned()
    };
    if utility {
        rewritten = rewritten.replace("UtilityScript", alias);
    }
    if rewritten == source {
        return None;
    }
    let mut value = value.clone();
    value["params"][field] = rewritten.into();
    Some(value.to_string())
}

fn log_command(shared: &Shared, connection: u32, value: &Value, methods: &ByCommandId) {
    if shared.log.is_none() {
        return;
    }
    let method = value["method"].as_str().unwrap_or_default();
    if let Some(id) = value["id"].as_u64() {
        methods.lock_unpoisoned().insert(id, method.to_owned());
    }
    shared.log(serde_json::json!({
        "conn": connection, "kind": "cmd", "id": value["id"], "method": method,
        "session": value["sessionId"],
    }));
}

fn log_upstream(shared: &Shared, connection: u32, value: &Value, methods: &ByCommandId) {
    if shared.log.is_none() {
        return;
    }
    if let Some(id) = value["id"].as_u64() {
        let method = methods.lock_unpoisoned().remove(&id);
        shared.log(serde_json::json!({
            "conn": connection, "kind": "resp", "id": id, "method": method,
            "error": value["error"]["message"], "session": value["sessionId"],
        }));
    } else {
        shared.log(serde_json::json!({
            "conn": connection, "kind": "event", "method": value["method"],
            "session": value["sessionId"],
        }));
    }
}

fn log_to_client(shared: &Shared, connection: u32, text: &str) {
    if shared.log.is_none() {
        return;
    }
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        shared.log(serde_json::json!({
            "conn": connection, "kind": "to-client", "id": value["id"],
            "method": value["method"], "session": value["sessionId"],
            "context": value["params"]["context"]["id"],
            "frame": value["params"]["context"]["auxData"]["frameId"],
            "name": value["params"]["context"]["name"],
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[test]
    fn held_sessions_queue_and_other_sessions_pass() {
        let held: Held = Arc::default();
        held.lock_unpoisoned().insert("A".into(), Vec::new());
        assert!(hold(&held, "A", Message::text("1")).is_none());
        assert!(hold(&held, "B", Message::text("2")).is_some());
        assert_eq!(held.lock_unpoisoned()["A"], [Message::text("1")]);
    }

    #[test]
    fn mirrors_metrics_commands_only_on_pages_eoka_set_up() {
        let pages: PageTargets = Arc::default();
        pages.lock_unpoisoned().insert("S1".into(), "T1".into());
        let set = serde_json::json!({"id":3,"method":"Emulation.setDeviceMetricsOverride","sessionId":"S1","params":{"width":700}});
        assert_eq!(
            metrics_command(&set, &pages),
            Some((3, "T1".into(), Some(serde_json::json!({"width":700}))))
        );
        let clear = serde_json::json!({"id":4,"method":"Emulation.clearDeviceMetricsOverride","sessionId":"S1"});
        assert_eq!(
            metrics_command(&clear, &pages),
            Some((4, "T1".into(), None))
        );
        let other = serde_json::json!({"id":5,"method":"Emulation.clearDeviceMetricsOverride","sessionId":"S2"});
        assert_eq!(metrics_command(&other, &pages), None);
        let unrelated = serde_json::json!({"id":6,"method":"Page.reload","sessionId":"S1"});
        assert_eq!(metrics_command(&unrelated, &pages), None);
    }

    #[test]
    fn loopback_hosts_only() {
        assert!(loopback_host(Some("127.0.0.1:9222")));
        assert!(loopback_host(Some("localhost")));
        assert!(loopback_host(Some("[::1]:80")));
        assert!(!loopback_host(Some("evil.example:9222")));
        assert!(!loopback_host(Some("127.0.0.1.evil.example")));
        assert!(!loopback_host(None));
    }

    #[test]
    fn strips_source_url_markers_only_from_scripts() {
        let pptr = r#"{"id":1,"method":"Runtime.callFunctionOn","params":{"functionDeclaration":"() => 1\n//# sourceURL=pptr:evaluate;x\n"}}"#;
        let parse = |text: &str| serde_json::from_str::<Value>(text).unwrap();
        let out = parse(&strip_source_url(&parse(pptr), "uS9x").unwrap());
        assert_eq!(out["params"]["functionDeclaration"], "() => 1\n");
        let other =
            r#"{"id":2,"method":"Page.navigate","params":{"url":"https://x/?sourceURL=1"}}"#;
        assert!(strip_source_url(&parse(other), "uS9x").is_none());
        let plain =
            r#"{"id":3,"method":"Runtime.evaluate","params":{"expression":"'sourceURL='"}}"#;
        assert!(strip_source_url(&parse(plain), "uS9x").is_none());
        let pw = r#"{"id":4,"method":"Runtime.evaluate","params":{"expression":"class UtilityScript {} new UtilityScript()"}}"#;
        let out = parse(&strip_source_url(&parse(pw), "uS9x").unwrap());
        assert_eq!(out["params"]["expression"], "class uS9x {} new uS9x()");
    }

    /// A fake Chrome: answers /json/version and accepts one WebSocket that
    /// emits Target.attachedToTarget, then records what it receives. It
    /// answers `Page.enable` 300ms late, as Chrome does on a fresh tab.
    async fn fake_chrome() -> (u16, mpsc::UnboundedReceiver<Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen, received) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut peek = [0u8; 64];
                let n = stream.peek(&mut peek).await.unwrap();
                if peek[..n].starts_with(b"GET /json") {
                    let mut request = [0u8; 1024];
                    let _ = stream.read(&mut request).await;
                    let body = format!(
                        r#"{{"Browser":"Chrome/156","webSocketDebuggerUrl":"ws://127.0.0.1:{port}/devtools/browser/abc"}}"#
                    );
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(reply.as_bytes()).await.unwrap();
                    continue;
                }
                let seen = seen.clone();
                tokio::spawn(async move {
                    let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    let (mut sink, mut ws) = ws.split();
                    let (out, mut outgoing) = mpsc::unbounded_channel::<Value>();
                    tokio::spawn(async move {
                        while let Some(value) = outgoing.recv().await {
                            let _ = sink.send(Message::text(value.to_string())).await;
                        }
                    });
                    while let Some(Ok(Message::Text(text))) = ws.next().await {
                        let value: Value = serde_json::from_str(&text).unwrap();
                        if value["method"] == "Target.setAutoAttach" {
                            let event = serde_json::json!({"method":"Target.attachedToTarget","params":{"sessionId":"S1","targetInfo":{"targetId":"T1","type":"page"},"waitingForDebugger":true}});
                            out.send(event).unwrap();
                        }
                        if let Some(id) = value["id"].as_u64() {
                            let result = match value["method"].as_str() {
                                Some("Page.getFrameTree") => {
                                    serde_json::json!({"frameTree":{"frame":{"id":"F1","securityOrigin":"http://x"}}})
                                }
                                Some("Runtime.evaluate") => {
                                    serde_json::json!({"result":{"objectId":"99.7.1"}})
                                }
                                _ => serde_json::json!({}),
                            };
                            let reply = serde_json::json!({"id": id, "result": result, "sessionId": value["sessionId"]});
                            if value["method"] == "Page.enable" {
                                let out = out.clone();
                                tokio::spawn(async move {
                                    tokio::time::sleep(Duration::from_millis(300)).await;
                                    let _ = out.send(reply);
                                });
                            } else {
                                out.send(reply).unwrap();
                            }
                        }
                        let _ = seen.send(value);
                    }
                });
            }
        });
        (port, received)
    }

    async fn raw_get(port: u16, path: &str, extra: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{extra}\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = vec![0u8; 256];
        let n = stream.read(&mut response).await.unwrap();
        String::from_utf8_lossy(&response[..n]).into_owned()
    }

    #[tokio::test]
    async fn proxy_guards_the_endpoint_and_sets_up_client_pages() {
        let (port, mut received) = fake_chrome().await;
        let (adopted_tx, mut adopted_rx) = mpsc::unbounded_channel::<(String, bool)>();
        let adopter: Adopter = Arc::new(move |target, fresh| {
            let adopted_tx = adopted_tx.clone();
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                let _ = adopted_tx.send((target, fresh));
                Ok(())
            })
        });
        let proxy = serve(
            &format!("ws://127.0.0.1:{port}/devtools/browser/abc"),
            CdpProxyOptions::default(),
            Some(PageHooks {
                adopt: adopter,
                viewport: Arc::new(|_, _| Box::pin(async { Ok(()) })),
                timezone: Arc::new(|_, _| Box::pin(async { Ok(()) })),
                context: Arc::new(|_, _| {}),
            }),
        )
        .await
        .unwrap();
        let proxy_port: u16 = proxy
            .http_url()
            .rsplit(':')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let path = proxy
            .ws_url()
            .split_once(&format!(":{proxy_port}"))
            .unwrap()
            .1
            .to_owned();

        // A browser page (Origin header) and a wrong token are refused.
        assert!(
            raw_get(proxy_port, &path, "Origin: https://evil.example\r\n")
                .await
                .starts_with("HTTP/1.1 403")
        );
        assert!(raw_get(proxy_port, "/devtools/browser/abc", "")
            .await
            .starts_with("HTTP/1.1 403"));

        // /json/version points back at the proxy.
        let version = tokio::task::spawn_blocking(move || {
            super::super::discover::http_get("127.0.0.1", proxy_port, "/json/version")
        })
        .await
        .unwrap()
        .unwrap();
        assert!(version.contains(proxy.ws_url()), "{version}");

        // eoka adopts a client's page before the client's own commands on it
        // reach Chrome.
        let (mut client, _) = tokio_tungstenite::connect_async(proxy.ws_url())
            .await
            .unwrap();
        client
            .send(Message::text(
                r#"{"id":1,"method":"Target.setAutoAttach","params":{}}"#,
            ))
            .await
            .unwrap();
        let mut client_saw = Vec::new();
        while client_saw.len() < 2 {
            if let Some(Ok(Message::Text(text))) = client.next().await {
                client_saw.push(serde_json::from_str::<Value>(&text).unwrap());
            }
        }
        client
            .send(Message::text(
                r#"{"id":2,"method":"Runtime.runIfWaitingForDebugger","sessionId":"S1"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(
            received.recv().await.unwrap()["method"],
            "Target.setAutoAttach"
        );
        let release = received.recv().await.unwrap();
        assert_eq!(release["method"], "Runtime.runIfWaitingForDebugger");
        let (target, fresh) = adopted_rx
            .try_recv()
            .expect("adoption finished before the release was forwarded");
        assert_eq!((target.as_str(), fresh), ("T1", true));
        let reply = tokio::time::timeout(Duration::from_secs(2), client.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let reply: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
        assert_eq!(reply["id"], 2);
    }

    /// Without this each small message sent right after another waits about
    /// 40 ms, several times per Playwright call.
    #[tokio::test]
    async fn both_sockets_send_small_messages_at_once() {
        let (upstream_port, _received) = fake_chrome().await;
        let shared = Shared {
            upstream_host: "127.0.0.1".into(),
            upstream_port,
            upstream_browser_path: "/devtools/browser/abc".into(),
            token: String::new(),
            port: 0,
            log: None,
            started: Instant::now(),
            pages: None,
            pass_through: true,
            utility_alias: identifier_alias(),
            runtime: RuntimeMode::Forward,
        };
        let upstream = connect_upstream(&shared, "/devtools/browser/abc")
            .await
            .unwrap();
        let MaybeTlsStream::Plain(upstream) = upstream.get_ref() else {
            panic!("the connection to Chrome is not plain TCP");
        };
        assert!(upstream.nodelay().unwrap());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/", listener.local_addr().unwrap());
        let client = tokio::spawn(async move { tokio_tungstenite::connect_async(url).await });
        let (stream, _) = listener.accept().await.unwrap();
        let accepted = accept_client(stream).await.unwrap();
        assert!(accepted.get_ref().nodelay().unwrap());
        client.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn emulated_runtime_enable_never_reaches_chrome() {
        let (port, mut received) = fake_chrome().await;
        let options = CdpProxyOptions {
            mode: ProxyMode::Stealth {
                runtime: RuntimeMode::Emulate,
            },
            ..Default::default()
        };
        let proxy = serve(
            &format!("ws://127.0.0.1:{port}/devtools/browser/abc"),
            options,
            None,
        )
        .await
        .unwrap();
        let (mut client, _) = tokio_tungstenite::connect_async(proxy.ws_url())
            .await
            .unwrap();
        client
            .send(Message::text(
                r#"{"id":5,"method":"Runtime.enable","sessionId":"S1"}"#,
            ))
            .await
            .unwrap();
        let mut seen = Vec::new();
        while seen.len() < 2 {
            let message = tokio::time::timeout(Duration::from_secs(5), client.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            seen.push(serde_json::from_str::<Value>(message.to_text().unwrap()).unwrap());
        }
        assert_eq!(seen[0]["id"], 5, "answered locally: {}", seen[0]);
        assert_eq!(seen[1]["method"], "Runtime.executionContextCreated");
        let context = &seen[1]["params"]["context"];
        assert_eq!(context["id"], 7);
        assert_eq!(context["auxData"]["frameId"], "F1");
        assert_eq!(context["auxData"]["isDefault"], true);
        let mut chrome_saw = Vec::new();
        while let Ok(value) = received.try_recv() {
            chrome_saw.push(value["method"].as_str().unwrap_or_default().to_owned());
        }
        assert!(
            !chrome_saw.iter().any(|m| m == "Runtime.enable"),
            "{chrome_saw:?}"
        );
        assert!(
            chrome_saw.iter().any(|m| m == "Page.getFrameTree"),
            "{chrome_saw:?}"
        );
    }

    /// Playwright sends `Page.enable`, `Page.getFrameTree` and `Runtime.enable`
    /// together and drops a context whose frame its frame tree has not shown
    /// yet; on a fresh blank tab nothing re-announces it, so `evaluate` hung.
    #[tokio::test]
    async fn emulated_contexts_follow_the_replies_to_earlier_commands() {
        let (port, _received) = fake_chrome().await;
        // The default options emulate `Runtime.enable`.
        let proxy = serve(
            &format!("ws://127.0.0.1:{port}/devtools/browser/abc"),
            CdpProxyOptions::default(),
            None,
        )
        .await
        .unwrap();
        let (mut client, _) = tokio_tungstenite::connect_async(proxy.ws_url())
            .await
            .unwrap();
        for command in [
            r#"{"id":4,"method":"Page.enable","sessionId":"S1"}"#,
            r#"{"id":5,"method":"Page.getFrameTree","sessionId":"S1"}"#,
            r#"{"id":6,"method":"Runtime.enable","sessionId":"S1"}"#,
        ] {
            client.send(Message::text(command)).await.unwrap();
        }
        let mut order = Vec::new();
        while !order
            .iter()
            .any(|seen| seen == "Runtime.executionContextCreated")
        {
            let message = tokio::time::timeout(Duration::from_secs(5), client.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let value: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
            order.push(match value["method"].as_str() {
                Some(method) => method.to_owned(),
                None => value["id"].to_string(),
            });
        }
        let created = order.len() - 1;
        for id in ["4", "5"] {
            let replied = order.iter().position(|seen| seen == id);
            assert!(replied.is_some_and(|at| at < created), "{order:?}");
        }
    }
}
