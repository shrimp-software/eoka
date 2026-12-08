use std::time::Duration;
use std::{collections::HashMap, future::Future, sync::Arc};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Semaphore,
};

#[derive(Clone, Debug)]
pub struct Request {
    pub target: String,
    pub headers: HashMap<String, String>,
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
                            let headers = text.split("\r\n").skip(1).filter_map(|line| {
                                line.split_once(':').map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
                            }).collect();
                            let response = handler(Request { target, headers }).await;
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

/// Default (shipping) config, on the pinned test Chrome when one is configured.
pub async fn launch(configure: impl FnOnce(&mut eoka::BrowserConfig)) -> eoka::Browser {
    eoka::Browser::launch_with(|c| {
        c.launch.chrome_path = std::env::var_os("EOKA_TEST_CHROME_PATH").map(Into::into);
        configure(c);
        // Windows Chrome resolves the system proxy settings (WPAD auto-detect)
        // before its first request, which on CI runners can hold a fresh
        // profile's first navigation past the fixtures' 5s CDP timeout. The
        // fixtures are loopback, so tests without a proxy skip that lookup.
        let no_proxy = "--no-proxy-server";
        if cfg!(windows) && c.proxy.is_none() && !c.launch.extra_args.iter().any(|a| a == no_proxy)
        {
            c.launch.extra_args.push(no_proxy.into());
        }
    })
    .await
    .unwrap()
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
