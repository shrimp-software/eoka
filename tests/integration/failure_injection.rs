//! Failure injection: Chrome dies, a renderer crashes or is swapped, the
//! connection drops, the event buffer overflows. Each ends in a clear error
//! code within seconds, never a hang, and what survives keeps working.

use crate::support::{self, HttpFixture, Response};
use eoka::{Browser, ErrorCode};
use serde_json::{json, Value};
use std::future::{Future, IntoFuture};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What the stealth setup gives every document of a tab.
const IDENTITY: &str = "[navigator.userAgent, navigator.platform, navigator.hardwareConcurrency, navigator.languages.join()]";

/// How long a failure may take to surface.
const PROMPT: Duration = Duration::from_secs(3);
/// Far longer than any test should run: hitting it means a hang.
const NEVER: Duration = Duration::from_secs(30);

async fn prompt<T>(what: &str, future: impl Future<Output = T>) -> T {
    tokio::time::timeout(PROMPT, future)
        .await
        .unwrap_or_else(|_| panic!("{what} still pending after {PROMPT:?}"))
}

/// The pid of the Chrome browser process this test process launched: the
/// one child of ours without a `--type=` switch.
#[cfg(target_os = "linux")]
fn browser_pid() -> i32 {
    let ours = std::process::id().to_string();
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let (Ok(stat), Ok(cmdline)) = (
            std::fs::read_to_string(entry.path().join("stat")),
            std::fs::read(entry.path().join("cmdline")),
        ) else {
            continue;
        };
        // The parent pid is the second field after the parenthesised name.
        let parent = stat
            .rsplit_once(") ")
            .and_then(|(_, rest)| rest.split(' ').nth(1));
        let child = !String::from_utf8_lossy(&cmdline).contains("--type=");
        if parent == Some(ours.as_str()) && child {
            found.push(pid);
        }
    }
    assert_eq!(
        found.len(),
        1,
        "expected one Chrome browser child: {found:?}"
    );
    found[0]
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires Chrome"]
async fn killing_chrome_fails_pending_and_later_calls_promptly() {
    let browser = support::browser().await;
    let fixture = HttpFixture::html("<p id=p>alive</p>").await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let element = page.find("#p").await.unwrap();
    let waiting = tokio::spawn({
        let page = page.clone();
        async move { page.wait_for("#never", NEVER).await.map(drop) }
    });
    let evaluating = tokio::spawn({
        let page = page.clone();
        async move { page.eval::<Value>("new Promise(() => {})").await.map(drop) }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;

    let status = std::process::Command::new("kill")
        .args(["-9", &browser_pid().to_string()])
        .status()
        .unwrap();
    assert!(status.success());

    for (name, task) in [("wait_for", waiting), ("eval", evaluating)] {
        let error = prompt(name, task).await.unwrap().unwrap_err();
        assert_eq!(error.code(), ErrorCode::Transport, "{name}: {error:?}");
    }
    let error = prompt("title", page.title()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Transport, "{error:?}");
    let error = prompt("element text", element.text()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Transport, "{error:?}");
    let error = prompt("new_page", browser.new_page("about:blank"))
        .await
        .err()
        .expect("new_page succeeded on a dead browser");
    assert_eq!(error.code(), ErrorCode::Transport, "{error:?}");
    prompt("close", browser.close()).await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_crashed_renderer_fails_pending_calls_and_the_tab_recovers() {
    let browser = support::browser().await;
    let fixture = HttpFixture::html("<p id=p>alive</p>").await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let element = page.find("#p").await.unwrap();
    let identity: Value = page.eval(IDENTITY).await.unwrap();
    let waiting = tokio::spawn({
        let page = page.clone();
        async move { page.wait_for("#never", NEVER).await.map(drop) }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;

    // chrome://kill ends the renderer process, as the OOM killer would.
    // (Page.crash leaves it hung rather than gone.)
    page.session()
        .send::<_, Value>("Page.navigate", &json!({"url": "chrome://kill"}))
        .await
        .unwrap();

    let error = prompt("wait_for", waiting).await.unwrap().unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetCrashed, "{error:?}");
    let error = prompt("eval", page.eval::<Value>("1").into_future())
        .await
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetCrashed, "{error:?}");
    let error = prompt("element text", element.text()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetCrashed, "{error:?}");
    let error = prompt("url", page.url()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetCrashed, "{error:?}");

    // Navigating gives the tab a new renderer.
    tokio::time::timeout(Duration::from_secs(10), page.goto(&fixture.url))
        .await
        .expect("goto after crash hung")
        .unwrap();
    assert_eq!(
        page.find("#p").await.unwrap().text().await.unwrap(),
        "alive"
    );
    let error = prompt("old element", element.text()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetStale, "{error:?}");
    // The new renderer gets the same stealth setup.
    assert_eq!(page.eval::<Value>(IDENTITY).await.unwrap(), identity);

    // reload recovers a crashed tab too.
    page.session()
        .send::<_, Value>("Page.navigate", &json!({"url": "chrome://kill"}))
        .await
        .unwrap();
    let error = prompt("title", page.title()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetCrashed, "{error:?}");
    tokio::time::timeout(Duration::from_secs(10), page.reload())
        .await
        .expect("reload after crash hung")
        .unwrap();
    assert_eq!(
        page.find("#p").await.unwrap().text().await.unwrap(),
        "alive"
    );

    // So does history navigation.
    kill_renderer(&page).await;
    tokio::time::timeout(Duration::from_secs(10), page.back())
        .await
        .expect("back after crash hung")
        .unwrap();
    assert_eq!(
        page.find("#p").await.unwrap().text().await.unwrap(),
        "alive"
    );

    // Navigating with headers needs the renderer to take the headers first:
    // it fails clearly, its cleanup recovers the tab, and goto works.
    kill_renderer(&page).await;
    let headers = std::collections::HashMap::from([("x-fixture".to_owned(), "1".to_owned())]);
    let error = prompt(
        "goto_with_headers",
        page.goto_with_headers(&fixture.url, headers.clone())
            .into_future(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetCrashed, "{error:?}");
    tokio::time::timeout(Duration::from_secs(10), page.goto(&fixture.url))
        .await
        .expect("goto after crash hung")
        .unwrap();
    page.goto_with_headers(&fixture.url, headers).await.unwrap();
    page.wait_for_network_idle(Duration::from_millis(200), Duration::from_secs(10))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

/// End the page's renderer process, as the OOM killer would, and wait until
/// eoka has seen the crash.
async fn kill_renderer(page: &eoka::Page) {
    page.session()
        .send::<_, Value>("Page.navigate", &json!({"url": "chrome://kill"}))
        .await
        .unwrap();
    tokio::time::timeout(PROMPT, async {
        while page
            .title()
            .await
            .map_or_else(|e| e.code(), |_| ErrorCode::Timeout)
            != ErrorCode::TargetCrashed
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the renderer did not crash");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_element_from_before_a_renderer_swap_is_stale() {
    // The same markup on two sites: a cross-site navigation moves the tab
    // to a new renderer, whose backend node ids start over and collide.
    let fixture = HttpFixture::start(|request| async move {
        let site = if request
            .headers
            .get("host")
            .is_some_and(|h| h.starts_with("localhost"))
        {
            "second"
        } else {
            "first"
        };
        // Chrome numbers a node when DevTools first touches it, so handing
        // out ids to many elements on the second site reuses the old one.
        let filler = "<b></b>".repeat(if site == "second" { 300 } else { 5 });
        Response::html(&format!(
            "<div>{filler}<p id=target>{site}</p>{filler}</div>"
        ))
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let element = page.find("#target").await.unwrap();
    assert_eq!(element.text().await.unwrap(), "first");
    let pid = |page: eoka::Page| async move {
        page.eval::<Value>("1").await.unwrap();
        let info: Value = page
            .session()
            .transport()
            .send("SystemInfo.getProcessInfo", &json!({}))
            .await
            .unwrap();
        info["processInfo"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["type"] == "renderer")
            .map(|p| p["id"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };
    let before = pid(page.clone()).await;

    let second = fixture.url.replace("127.0.0.1", "localhost");
    page.goto(&second).await.unwrap();
    assert_eq!(
        page.find("#target").await.unwrap().text().await.unwrap(),
        "second"
    );
    assert!(page.find_all("b").await.unwrap().len() >= 600);
    let after = pid(page.clone()).await;
    assert!(
        after.iter().any(|pid| !before.contains(pid)),
        "the cross-site navigation kept the renderer: {before:?} {after:?}"
    );

    // An action on the handle resolves the old id in the new document and
    // stops before dispatch.
    let error = prompt("click", element.click().into_future())
        .await
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetStale, "{error:?}");
    for _ in 0..3 {
        let error = prompt("text", element.text()).await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::TargetStale, "{error:?}");
        let error = prompt("is_visible", element.is_visible())
            .await
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::TargetStale, "{error:?}");
    }
    browser.close().await.unwrap();
}

/// A TCP relay to Chrome's debugging port that can be cut.
struct Relay {
    port: u16,
    connections: Arc<Mutex<Vec<tokio::task::AbortHandle>>>,
    accept: tokio::task::JoinHandle<()>,
}

impl Relay {
    async fn start(upstream: u16) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(Mutex::new(Vec::new()));
        let accept = tokio::spawn({
            let connections = connections.clone();
            async move {
                while let Ok((mut client, _)) = listener.accept().await {
                    let task = tokio::spawn(async move {
                        let mut chrome = tokio::net::TcpStream::connect(("127.0.0.1", upstream))
                            .await
                            .unwrap();
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut chrome).await;
                    });
                    connections.lock().unwrap().push(task.abort_handle());
                }
            }
        });
        Self {
            port,
            connections,
            accept,
        }
    }

    /// Drop every relayed connection, as a network failure would.
    fn cut(&self) {
        self.accept.abort();
        for connection in self.connections.lock().unwrap().drain(..) {
            connection.abort();
        }
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_dropped_connection_fails_pending_and_later_calls_promptly() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let owner = support::browser_with(|c| {
        c.mode = eoka::Mode::Plain;
        c.launch
            .extra_args
            .push(format!("--remote-debugging-port={port}"));
    })
    .await;
    let relay = Relay::start(port).await;
    let browser = Browser::connect(relay.port).await.unwrap();
    let fixture = HttpFixture::html("<p id=p>alive</p>").await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let element = page.find("#p").await.unwrap();
    let waiting = tokio::spawn({
        let page = page.clone();
        async move { page.wait_for("#never", NEVER).await.map(drop) }
    });
    let evaluating = tokio::spawn({
        let page = page.clone();
        async move { page.eval::<Value>("new Promise(() => {})").await.map(drop) }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;

    relay.cut();

    for (name, task) in [("wait_for", waiting), ("eval", evaluating)] {
        let error = prompt(name, task).await.unwrap().unwrap_err();
        assert_eq!(error.code(), ErrorCode::Transport, "{name}: {error:?}");
    }
    let error = prompt("title", page.title()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Transport, "{error:?}");
    let error = prompt("element text", element.text()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Transport, "{error:?}");
    prompt("close", browser.close()).await.unwrap();

    // The browser on the other side is untouched.
    let page = owner.new_page(&fixture.url).await.unwrap();
    assert_eq!(
        page.find("#p").await.unwrap().text().await.unwrap(),
        "alive"
    );
    owner.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_event_flood_past_the_buffer_loses_no_navigation_or_wait() {
    // Frames attached and detached in batches that yield, so Chrome keeps
    // answering commands while thousands of events pour out.
    const PAGE: &str = "<p id=late></p><script>
        window.flood = async (batches) => {
            for (let b = 0; b < batches; b++) {
                for (let i = 0; i < 100; i++) { const f = document.createElement('iframe'); document.body.append(f); f.remove(); }
                await new Promise(r => setTimeout(r, 0));
            }
        };
    </script>";
    let fixture = HttpFixture::start(|request| async move {
        if request.target.starts_with("/slow") {
            // The navigation stays pending while the old document floods.
            tokio::time::sleep(Duration::from_secs(2)).await;
            Response::html("<p id=done>slow</p>")
        } else {
            Response::html(PAGE)
        }
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();

    // A navigation whose commit arrives behind more events than the buffer holds.
    page.eval::<Value>("flood(1000); null").await.unwrap();
    tokio::time::timeout(
        Duration::from_secs(20),
        page.goto(format!("{}slow", fixture.url)),
    )
    .await
    .expect("navigation under an event flood hung")
    .unwrap();
    assert_eq!(
        page.find("#done").await.unwrap().text().await.unwrap(),
        "slow"
    );

    // A wait that runs during a flood still sees the change after it.
    page.goto(&fixture.url).await.unwrap();
    page.eval::<Value>(
        "flood(20).then(() => { document.querySelector('#late').textContent = 'here'; }); null",
    )
    .await
    .unwrap();
    tokio::time::timeout(
        Duration::from_secs(20),
        page.wait_for_text("here", Duration::from_secs(15)),
    )
    .await
    .expect("wait under an event flood hung")
    .unwrap();
    assert!(!page.session().transport().is_closed());
    browser.close().await.unwrap();
}
