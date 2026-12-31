//! WebSocket connection and transport construction.

use std::time::Instant;

use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, Request};
use tokio_tungstenite::tungstenite::Error as WsError;

use super::outlived::BrowserAddress;
use super::*;

/// A Chrome that takes this long to answer is behind a network, where fewer
/// bytes are worth the time it takes to compress them. One on this machine or
/// next to it answers in about 1ms, and compressing would slow it down.
const DISTANT: Duration = Duration::from_millis(20);
/// An answer that takes longer waited for something else, such as a person who
/// allows the connection. They must not be asked twice.
const HELD_UP: Duration = Duration::from_secs(1);

/// What a transport takes over besides its socket. Fields drop in order, so a
/// failed connection kills an owned child before removing its runtime directory.
#[derive(Default)]
pub(super) struct TransportParts {
    pub(super) child: Option<ChildCleanupGuard>,
    pub(super) runtime: Option<RuntimeDirectory>,
    pub(super) browser_endpoint: Option<String>,
}

/// How a transport reaches Chrome.
pub(super) enum Wire {
    WebSocket(Box<WsStream>),
    #[cfg(unix)]
    Pipe(super::pipe::ChromePipe),
}

impl Wire {
    /// Where to ask for the browser behind `ws_url`, if that is safe.
    fn browser_address(&self, ws_url: Option<&str>) -> Option<BrowserAddress> {
        match self {
            Self::WebSocket(stream) => BrowserAddress::new(ws_url?, stream.get_ref().socket()),
            #[cfg(unix)]
            Self::Pipe(_) => None,
        }
    }

    fn split(
        self,
        #[cfg_attr(
            not(unix),
            expect(
                unused_variables,
                reason = "only the pipe reads it, and only Unix has one"
            )
        )]
        interception: &Arc<FetchInterceptor>,
    ) -> Result<(WsSink, WsSource, ShutdownHandle, Option<Arc<Link>>)> {
        match self {
            Self::WebSocket(stream) => {
                let shutdown = super::shutdown::duplicate_socket(&stream)?;
                let link = stream.get_ref().link();
                let outbound = stream.get_ref().outbound();
                let (sink, source) = (*stream).split();
                let sink: WsSink = match outbound {
                    Some(mut outbound) => Box::pin(
                        sink.with(move |message| std::future::ready(outbound.encode(message))),
                    ),
                    None => Box::pin(sink),
                };
                Ok((sink, Box::pin(source), shutdown, Some(link)))
            }
            #[cfg(unix)]
            Self::Pipe(pipe) => {
                let (sink, source, shutdown) = super::pipe::open(pipe, Arc::clone(interception))?;
                Ok((
                    Box::pin(sink),
                    Box::pin(source),
                    ShutdownHandle::Pipe(shutdown),
                    None,
                ))
            }
        }
    }
}

/// Which CDP commands a [`Transport`] refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum CommandFilter {
    /// Refuse commands pages can detect (`Runtime.enable`, `Debugger.enable`,
    /// `Console.enable`, ...) with a `cdp_error` naming `filter_cdp`. What
    /// [`Mode::Stealth`](crate::Mode::Stealth) uses.
    #[default]
    BlockDetectable,
    /// Send every command, as [`Mode::Plain`](crate::Mode::Plain) does.
    AllowAll,
}

impl Transport {
    /// Create a new transport connecting to Chrome via WebSocket, with a
    /// 30-second command timeout.
    pub async fn new(child: Child, ws_url: &str) -> Result<Self> {
        Self::new_with_options(child, ws_url, None, DEFAULT_CDP_TIMEOUT).await
    }

    /// Connect the WebSocket and return the stream. Messages are compressed if
    /// Chrome is `DISTANT` and supports it; one eoka `started` never is.
    pub(super) async fn ws_connect(
        ws_url: &str,
        timeout: Duration,
        started: bool,
    ) -> Result<WsStream> {
        if !ws_url.starts_with("ws://") {
            return Err(Error::transport(format!(
                "Invalid WebSocket URL (expected ws://...): {ws_url}"
            )));
        }
        let connect = async {
            let request = ws_url.into_client_request()?;
            let begun = Instant::now();
            let socket = open_socket(&request).await?;
            let distant = !started && begun.elapsed() >= DISTANT;
            let begun = Instant::now();
            let stream = upgrade(request, socket, distant).await?;
            if distant {
                stream.get_ref().link().set_distant(begun.elapsed());
            }
            // How long the answer took, if compression is still to be offered.
            Ok((stream, (!started && !distant).then(|| begun.elapsed())))
        };
        let begun = Instant::now();
        let (stream, answered_in) = tokio::time::timeout(timeout, connect)
            .await
            .map_err(|_| Error::timeout("WebSocket connection exceeded its deadline"))?
            .map_err(|e: WsError| Error::transport(format!("WebSocket connect failed: {e}")))?;
        let stream = match answered_in {
            Some(answered_in) => {
                let rest = timeout.saturating_sub(begun.elapsed());
                compressed_instead(ws_url, answered_in, rest)
                    .await
                    .unwrap_or(stream)
            }
            None => stream,
        };
        let compressed = stream.get_ref().is_compressed();
        tracing::debug!(compressed, "WebSocket connected to {}", ws_url);
        Ok(stream)
    }

    /// Spawn the reader task and build the Transport from a connected stream.
    /// The child guard still kills an owned child if this fails.
    pub(super) fn build(
        parts: TransportParts,
        wire: Wire,
        proxy_auth: Option<(String, String)>,
        cdp_timeout: Duration,
        filter_cdp: bool,
    ) -> Result<Self> {
        let TransportParts {
            mut child,
            runtime,
            browser_endpoint,
        } = parts;
        let request_base_auth = proxy_auth.is_some();
        let interception = Arc::new(FetchInterceptor {
            proxy_auth,
            ..FetchInterceptor::default()
        });
        let address = wire.browser_address(browser_endpoint.as_deref());
        let (sink, source, shutdown_socket, link) = wire.split(&interception)?;
        let shutdown_socket = Arc::new(shutdown_socket);
        let child = child.as_mut().map(ChildCleanupGuard::take).transpose()?;
        // A Chrome eoka started is on this machine: no network to lose, and a
        // stopped one recovers however long it was stopped.
        let link = link.filter(|_| child.is_none());
        tracing::debug!("CDP timeout set to {:?}", cdp_timeout);

        let writer: SharedSink = Arc::new(Mutex::new(sink));

        let pending: Arc<PendingMap> = Arc::default();
        let completion_routes = Arc::new(CompletionRoutes::default());
        let sessions = Arc::new(Sessions::default());
        let closed = Arc::new(AtomicBool::new(false));
        let lifecycle = LifecycleSink::default();
        let attach_routes = super::AttachRoutes::default();
        let (reader_events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let event_tx = reader_events.downgrade();
        let (commands, command_queue) = mpsc::unbounded_channel();
        let (replies, reply_queue) = mpsc::unbounded_channel();

        let idle_routes = Arc::new(std::sync::Mutex::new(HashMap::new()));
        // Construct the guard before spawning: abort-before-first-poll must
        // still shut down the socket while Transport retains the writer.
        let writer_failed = Arc::new(tokio::sync::Notify::new());
        let completion_state = ReaderCompletionState {
            closed: Arc::clone(&closed),
            reason: CloseReason::default(),
            shutdown: SocketShutdownGuard(Arc::clone(&shutdown_socket)),
            lifecycle: Arc::clone(&lifecycle),
            attach_routes: Arc::clone(&attach_routes),
            sessions: Arc::clone(&sessions),
            writer_failed: Arc::clone(&writer_failed),
        };
        let writer_state = writer::WriterState {
            closed: Arc::clone(&closed),
            reason: Arc::clone(&completion_state.reason),
            // A stopped Chrome of our own leaves its pipe full until it goes on;
            // one that exits closes it.
            write_timeout: child.as_ref().map_or(cdp_timeout, |_| Duration::MAX),
            shutdown: SocketShutdownGuard(Arc::clone(&shutdown_socket)),
            failed: writer_failed,
            link: link.clone(),
        };
        let writing = writer::writer_loop(writer.clone(), reply_queue, command_queue, writer_state);
        let writer_handle = tokio::spawn(writing);
        let give_up = completion_state.give_up();
        let reader = Self::reader_loop(
            source,
            Arc::clone(&pending),
            completion_state,
            reader_events,
            replies.clone(),
            Arc::clone(&idle_routes),
            Arc::clone(&interception),
        );
        let reader_handle = tokio::spawn(link::watch_while(
            reader,
            link.clone(),
            Arc::clone(&pending),
            replies,
            address,
            give_up,
        ));

        Ok(Self {
            target_discovery: tokio::sync::OnceCell::new(),
            download_watches: tokio::sync::Mutex::default(),
            child: std::sync::Mutex::new(child),
            runtime: std::sync::Mutex::new(runtime),
            browser_endpoint,
            closed,
            writer,
            commands,
            writer_handle,
            lifecycle,
            attach_routes,
            shutdown_socket,
            next_id: AtomicU64::new(COMMAND_ID_MIN),
            pending,
            sessions,
            completion_routes,
            windows: crate::cdp::window_turns::Windows::default(),
            event_tx,
            listened_to: AtomicBool::new(false),
            request_routes: Arc::clone(&interception.requests),
            response_routes: Arc::clone(&interception.responses),
            idle_routes,
            request_base_auth,
            session_auth: Arc::clone(&interception.session_auth),
            network_uses: Arc::clone(&interception.network_uses),
            cmd_timeout: cdp_timeout,
            probe: super::ProbeTiming::default(),
            link,
            reader_handle,
            filter_cdp,
        })
    }

    /// Create a new transport with proxy auth and a configurable CDP timeout.
    pub async fn new_with_options(
        child: Child,
        ws_url: &str,
        proxy_auth: Option<(String, String)>,
        cdp_timeout: Duration,
    ) -> Result<Self> {
        Self::new_with_runtime_options(
            child,
            DevTools::WebSocket(ws_url.to_owned()),
            proxy_auth,
            cdp_timeout,
            true,
            None,
        )
        .await
    }

    pub(crate) async fn new_with_runtime_options(
        child: Child,
        devtools: DevTools,
        proxy_auth: Option<(String, String)>,
        cdp_timeout: Duration,
        filter_cdp: bool,
        runtime: Option<RuntimeDirectory>,
    ) -> Result<Self> {
        let parts = TransportParts {
            child: Some(ChildCleanupGuard::new(child)),
            runtime,
            browser_endpoint: None,
        };
        match devtools {
            DevTools::WebSocket(ws_url) => {
                Self::open(parts, &ws_url, proxy_auth, cdp_timeout, filter_cdp).await
            }
            #[cfg(unix)]
            DevTools::Pipe(pipe) => {
                Self::build(parts, Wire::Pipe(pipe), proxy_auth, cdp_timeout, filter_cdp)
            }
        }
    }

    /// Connect to an existing Chrome instance at the given WebSocket URL.
    /// Does not manage a Chrome process — caller owns the browser lifecycle.
    /// `cdp_timeout` bounds connection establishment and each CDP command;
    /// `filter` says whether detectable commands such as `Runtime.enable` are
    /// refused.
    pub async fn connect(
        ws_url: &str,
        cdp_timeout: Duration,
        filter: CommandFilter,
    ) -> Result<Self> {
        Self::connect_with_proxy_auth(
            ws_url,
            None,
            cdp_timeout,
            filter == CommandFilter::BlockDetectable,
        )
        .await
    }

    /// Connect with proxy credentials answered by the reader, as on launch.
    pub(crate) async fn connect_with_proxy_auth(
        ws_url: &str,
        proxy_auth: Option<(String, String)>,
        cdp_timeout: Duration,
        filter_cdp: bool,
    ) -> Result<Self> {
        Self::open(
            TransportParts::default(),
            ws_url,
            proxy_auth,
            cdp_timeout,
            filter_cdp,
        )
        .await
    }

    /// Connect to `ws_url` and build the transport. The guard kills an owned
    /// child if connecting fails or is cancelled.
    async fn open(
        mut parts: TransportParts,
        ws_url: &str,
        proxy_auth: Option<(String, String)>,
        cdp_timeout: Duration,
        filter_cdp: bool,
    ) -> Result<Self> {
        let stream = Self::ws_connect(ws_url, cdp_timeout, parts.child.is_some()).await?;
        parts.browser_endpoint = Some(ws_url.to_owned());
        Self::build(
            parts,
            Wire::WebSocket(Box::new(stream)),
            proxy_auth,
            cdp_timeout,
            filter_cdp,
        )
    }
}

async fn open_socket(request: &Request<()>) -> std::result::Result<TcpStream, WsError> {
    let host = request.uri().host().unwrap_or_default();
    let port = request.uri().port_u16().unwrap_or(80);
    let socket = TcpStream::connect(format!("{host}:{port}")).await?;
    // Nagle's algorithm would hold a command back until Chrome's side
    // has acknowledged the one before.
    socket.set_nodelay(true)?;
    Ok(socket)
}

async fn upgrade(
    mut request: Request<()>,
    socket: TcpStream,
    offer_compression: bool,
) -> std::result::Result<WsStream, WsError> {
    let stream = if offer_compression {
        request
            .headers_mut()
            .insert(deflate::HEADER, HeaderValue::from_static(deflate::OFFER));
        LinkStream::offering_compression(socket)
    } else {
        LinkStream::new(socket)
    };
    let (mut stream, response) =
        tokio_tungstenite::client_async_with_config(request, stream, Some(ws_config())).await?;
    if offer_compression {
        let agreed = deflate::agreed(response.headers())?;
        stream.get_mut().set_compression(agreed);
    }
    Ok(stream)
}

/// A second, compressed connection for a Chrome that took `answered_in` to
/// answer the upgrade although its TCP connection opened at once: an SSH tunnel
/// or a forwarded port, whose near end accepts for a distant Chrome. `None`
/// keeps the first one: when the second is quick, so that the first was only
/// slow by chance, or does not work out.
async fn compressed_instead(
    ws_url: &str,
    answered_in: Duration,
    timeout: Duration,
) -> Option<WsStream> {
    let request = ws_url.into_client_request().ok()?;
    // Elsewhere, a connection may start and bill a browser of its own.
    let is_chrome = request.uri().path().starts_with("/devtools/");
    if !is_chrome || !(DISTANT..HELD_UP).contains(&answered_in) {
        return None;
    }
    let connect = async {
        let socket = open_socket(&request).await?;
        upgrade(request, socket, true).await
    };
    let begun = Instant::now();
    let stream = tokio::time::timeout(timeout.min(answered_in * 3), connect)
        .await
        .ok()?
        .ok()?;
    let answered_in = begun.elapsed();
    if answered_in < DISTANT || !stream.get_ref().is_compressed() {
        return None;
    }
    stream.get_ref().link().set_distant(answered_in);
    Some(stream)
}
