//! WebSocket connection and transport construction.

use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::*;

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
    fn split(self) -> Result<(WsSink, WsSource, ShutdownHandle, Option<Arc<Link>>)> {
        match self {
            Self::WebSocket(stream) => {
                let shutdown = super::shutdown::duplicate_socket(&stream)?;
                let link = stream.get_ref().link();
                let (sink, source) = (*stream).split();
                Ok((Box::pin(sink), Box::pin(source), shutdown, Some(link)))
            }
            #[cfg(unix)]
            Self::Pipe(pipe) => {
                let (sink, source, shutdown) = super::pipe::open(pipe)?;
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

    /// Connect the WebSocket and return the stream.
    pub(super) async fn ws_connect(ws_url: &str, timeout: Duration) -> Result<WsStream> {
        if !ws_url.starts_with("ws://") {
            return Err(Error::transport(format!(
                "Invalid WebSocket URL (expected ws://...): {ws_url}"
            )));
        }
        let connect = async {
            let request = ws_url.into_client_request()?;
            let host = request.uri().host().unwrap_or_default();
            let port = request.uri().port_u16().unwrap_or(80);
            let socket = TcpStream::connect(format!("{host}:{port}")).await?;
            // Nagle's algorithm would hold a command back until Chrome's side
            // has acknowledged the one before.
            socket.set_nodelay(true)?;
            let stream = LinkStream::new(socket);
            tokio_tungstenite::client_async_with_config(request, stream, Some(ws_config())).await
        };
        let (stream, _resp) = tokio::time::timeout(timeout, connect)
            .await
            .map_err(|_| Error::timeout("WebSocket connection exceeded its deadline"))?
            .map_err(|e: tokio_tungstenite::tungstenite::Error| {
                Error::transport(format!("WebSocket connect failed: {e}"))
            })?;
        tracing::debug!("WebSocket connected to {}", ws_url);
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
        let (sink, source, shutdown_socket, link) = wire.split()?;
        let shutdown_socket = Arc::new(shutdown_socket);
        let child = child.as_mut().map(ChildCleanupGuard::take).transpose()?;
        // A Chrome eoka started is on this machine: no network to lose, and a
        // stopped one recovers however long it was stopped.
        let link = link.filter(|_| child.is_none());
        tracing::debug!("CDP timeout set to {:?}", cdp_timeout);

        let writer: SharedSink = Arc::new(Mutex::new(sink));

        let pending: Arc<PendingMap> = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let completion_routes = Arc::new(CompletionRoutes::default());
        let sessions = Arc::new(Sessions::default());
        let (closed, reason) = (Arc::new(AtomicBool::new(false)), CloseReason::default());
        let lifecycle = LifecycleSink::default();
        let attach_routes = super::AttachRoutes::default();
        let (reader_events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let event_tx = reader_events.downgrade();
        let (commands, command_queue) = mpsc::unbounded_channel();
        let (replies, reply_queue) = mpsc::unbounded_channel();

        let response_routes = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let request_routes = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let idle_routes = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let request_base_auth = proxy_auth.is_some();
        let session_auth = super::interception::SessionAuth::default();
        // Construct the guard before spawning: abort-before-first-poll must
        // still shut down the socket while Transport retains the writer.
        let writer_failed = Arc::new(tokio::sync::Notify::new());
        let completion_state = ReaderCompletionState {
            closed: Arc::clone(&closed),
            reason: Arc::clone(&reason),
            shutdown: SocketShutdownGuard(Arc::clone(&shutdown_socket)),
            lifecycle: Arc::clone(&lifecycle),
            attach_routes: Arc::clone(&attach_routes),
            sessions: Arc::clone(&sessions),
            writer_failed: Arc::clone(&writer_failed),
        };
        let writer_state = writer::WriterState {
            closed: Arc::clone(&closed),
            reason,
            write_timeout: cdp_timeout,
            shutdown: SocketShutdownGuard(Arc::clone(&shutdown_socket)),
            failed: writer_failed,
            link: link.clone(),
        };
        let writer_handle = tokio::spawn(writer::writer_loop(
            Arc::clone(&writer),
            reply_queue,
            command_queue,
            writer_state,
        ));
        let probes = replies.clone();
        let reader = Self::reader_loop(
            source,
            Arc::clone(&pending),
            completion_state,
            reader_events,
            replies,
            Arc::clone(&idle_routes),
            FetchInterceptor {
                responses: Arc::clone(&response_routes),
                requests: Arc::clone(&request_routes),
                proxy_auth,
                session_auth: Arc::clone(&session_auth),
            },
        );
        let reader_handle = tokio::spawn(link::watch_while(
            reader,
            link.clone(),
            Arc::clone(&pending),
            probes,
        ));

        Ok(Self {
            target_discovery: tokio::sync::OnceCell::new(),
            child: std::sync::Mutex::new(child),
            runtime: std::sync::Mutex::new(runtime),
            browser_endpoint,
            closed,
            writer,
            commands,
            writer_handle,
            lifecycle,
            attach_routes,
            new_pages: Arc::default(),
            shutdown_socket,
            next_id: AtomicU64::new(COMMAND_ID_MIN),
            pending,
            sessions,
            completion_routes,
            event_tx,
            request_routes,
            response_routes,
            idle_routes,
            request_base_auth,
            session_auth,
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
        let stream = Self::ws_connect(ws_url, cdp_timeout).await?;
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
