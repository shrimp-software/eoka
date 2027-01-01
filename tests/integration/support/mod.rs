use std::time::Duration;
use std::{collections::HashMap, future::Future, sync::Arc};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Semaphore,
};

mod silence;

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
                            let mut buffer = [0; 4096];
                            loop {
                                let mut bytes = Vec::new();
                                while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                                    let n = socket.read(&mut buffer).await.unwrap_or(0);
                                    if n == 0 { return; }
                                    bytes.extend_from_slice(&buffer[..n]);
                                    assert!(bytes.len() < 65536, "fixture request too large");
                                }
                                let text = String::from_utf8_lossy(&bytes);
                                let head = text.starts_with("HEAD");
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
                                // A connection for each request left a Windows runner without
                                // sockets (`ERR_NO_BUFFER_SPACE`). Others may have no body.
                                let keep = response.status.starts_with("200") && !head;
                                let connection = if keep { "keep-alive" } else { "close" };
                                let mut headers = format!("HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: {connection}\r\n", response.status, response.body.len());
                                for (name, value) in response.headers { headers.push_str(&format!("{name}: {value}\r\n")); }
                                headers.push_str("\r\n");
                                if socket.write_all(headers.as_bytes()).await.is_err() { return; }
                                if let Some(gate) = response.body_gate {
                                    let permit = gate.acquire().await.unwrap();
                                    permit.forget();
                                }
                                // An aborted browser request may disconnect.
                                if socket.write_all(&response.body).await.is_err() { return; }
                                if keep { continue; }
                                // Closing first could reset the connection, and with it a body
                                // that the browser has not read yet.
                                let _ = socket.shutdown().await;
                                let end = async { while socket.read(&mut buffer).await.is_ok_and(|n| n > 0) {} };
                                let _ = tokio::time::timeout(std::time::Duration::from_secs(5), end).await;
                                return;
                            }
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
    silence::record();
    eoka::Browser::launch_with(|c| {
        c.launch.chrome_path = std::env::var_os("EOKA_TEST_CHROME_PATH").map(Into::into);
        configure(c);
    })
}

/// Default (shipping) config, on the pinned test Chrome when one is configured.
pub async fn launch(configure: impl FnOnce(&mut eoka::BrowserConfig)) -> eoka::Browser {
    pinned(configure).await.unwrap()
}

/// [`launch`] with nothing changed. It keeps eoka's own command deadline: a
/// new page on a macOS runner has taken over 5s to answer its first command.
pub async fn browser() -> eoka::Browser {
    launch(|_| {}).await
}

/// [`browser`] that resolves `*.test` to this machine and gives every site its
/// own renderer.
pub async fn site_isolated_browser() -> eoka::Browser {
    site_isolated(eoka::Mode::default()).await.unwrap()
}

/// [`site_isolated_browser`] in `mode`.
pub fn site_isolated(mode: eoka::Mode) -> eoka::Launch {
    pinned(|c| {
        c.mode = mode;
        c.launch.extra_args.extend([
            "--host-resolver-rules=MAP *.test 127.0.0.1".into(),
            "--no-proxy-server".into(),
            "--site-per-process".into(),
        ]);
    })
}

/// [`site_isolated_browser`] in stealth and in plain mode. Await and close one
/// before the next: a Chrome takes 200 MB or more.
pub fn site_isolated_modes() -> [eoka::Launch; 2] {
    [eoka::Mode::default(), eoka::Mode::Plain].map(site_isolated)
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
