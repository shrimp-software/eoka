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
    let element = page.locator("#p").element().await.unwrap();
    let waiting = tokio::spawn({
        let page = page.clone();
        async move {
            page.wait_until(eoka::Expectation::visible("#never"))
                .timeout(NEVER)
                .await
                .map(drop)
        }
    });
    let evaluating = tokio::spawn({
        let page = page.clone();
        async move { page.eval::<Value>("new Promise(() => {})").await.map(drop) }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(browser.is_connected());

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
    assert!(!browser.is_connected());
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
    let element = page.locator("#p").element().await.unwrap();
    let identity: Value = page.eval(IDENTITY).await.unwrap();
    let waiting = tokio::spawn({
        let page = page.clone();
        async move {
            page.wait_until(eoka::Expectation::visible("#never"))
                .timeout(NEVER)
                .await
                .map(drop)
        }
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
        page.locator("#p")
            .element()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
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
    tokio::time::timeout(Duration::from_secs(10), page.act(eoka::Action::reload()))
        .await
        .expect("reload after crash hung")
        .unwrap();
    assert_eq!(
        page.locator("#p")
            .element()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "alive"
    );

    // So does history navigation.
    kill_renderer(&page).await;
    tokio::time::timeout(Duration::from_secs(10), page.act(eoka::Action::back()))
        .await
        .expect("back after crash hung")
        .unwrap();
    assert_eq!(
        page.locator("#p")
            .element()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "alive"
    );

    // Navigating with headers needs the renderer to take the headers first:
    // it fails clearly, its cleanup recovers the tab, and goto works.
    kill_renderer(&page).await;
    let headers = std::collections::HashMap::from([("x-fixture".to_owned(), "1".to_owned())]);
    let error = prompt(
        "goto with headers",
        page.goto(&fixture.url)
            .headers(headers.clone())
            .into_future(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetCrashed, "{error:?}");
    tokio::time::timeout(Duration::from_secs(10), page.goto(&fixture.url))
        .await
        .expect("goto after crash hung")
        .unwrap();
    page.goto(&fixture.url).headers(headers).await.unwrap();
    page.wait_until(eoka::Expectation::network_idle(Duration::from_millis(200)))
        .timeout(Duration::from_secs(10))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_crashed_tab_recovers_after_chrome_detaches_its_inspector() {
    let browser = support::browser().await;
    let fixture = HttpFixture::start(|request| async move {
        if let Some(inner) = request.target.strip_prefix("/outer?") {
            Response::html(&format!(
                "<iframe src=\"http://127.0.0.1:{inner}/\"></iframe>"
            ))
        } else {
            Response::html("<p id=p>alive</p>")
        }
    })
    .await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let other = browser.new_blank_page().await.unwrap();
    let session = page.session().session_id().as_str().to_owned();
    let mut events = page.session().transport().subscribe();
    kill_renderer(&page).await;

    // Chrome detaches the crashed tab's inspector ("Render process gone.")
    // once it disposes of the dead renderer, as when another tab embeds a
    // frame of the crashed tab's site. Chrome on Windows and macOS does not
    // always dispose of it that way (on macOS some runs never detach within
    // the wait); there the tab must recover all the same, and Linux, where
    // the detach always comes, keeps the regression covered.
    let outer = format!("http://localhost:{0}/outer?{0}", fixture.port());
    let detached = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            other.goto(&outer).await.unwrap();
            while let Ok(event) = events.try_recv() {
                if event.method == "Inspector.detached"
                    && event.session_id.as_ref().map(eoka::SessionId::as_str)
                        == Some(session.as_str())
                {
                    return;
                }
            }
        }
    })
    .await;
    assert!(
        detached.is_ok() || !cfg!(target_os = "linux"),
        "Chrome never detached the crashed tab's inspector"
    );

    let error = prompt("title", page.title()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetCrashed, "{error:?}");
    tokio::time::timeout(Duration::from_secs(10), page.goto(&fixture.url))
        .await
        .expect("goto after crash hung")
        .unwrap();
    assert_eq!(
        page.locator("#p")
            .element()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "alive"
    );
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
    let element = page.locator("#target").element().await.unwrap();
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
        page.locator("#target")
            .element()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "second"
    );
    assert!(page.locator("b").all().await.unwrap().len() >= 600);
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
    let element = page.locator("#p").element().await.unwrap();
    let waiting = tokio::spawn({
        let page = page.clone();
        async move {
            page.wait_until(eoka::Expectation::visible("#never"))
                .timeout(NEVER)
                .await
                .map(drop)
        }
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
    assert!(!browser.is_connected());
    prompt("close", browser.close()).await.unwrap();

    // The browser on the other side is untouched.
    let page = owner.new_page(&fixture.url).await.unwrap();
    assert_eq!(
        page.locator("#p")
            .element()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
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
        page.locator("#done")
            .element()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        "slow"
    );

    // A wait that runs during a flood still sees the change after it.
    page.goto(&fixture.url).await.unwrap();
    page.eval::<Value>(
        "flood(20).then(() => { document.querySelector('#late').textContent = 'here'; }); null",
    )
    .await
    .unwrap();
    // The flood alone takes ~8s on a Linux runner and twice that on macOS,
    // so the deadline is sized for the slow runner, not for the flood.
    tokio::time::timeout(
        Duration::from_secs(60),
        page.wait_until(eoka::Expectation::visible(eoka::LocatorSpec::text("here")))
            .timeout(Duration::from_secs(45)),
    )
    .await
    .expect("wait under an event flood hung")
    .unwrap();
    assert!(!page.session().transport().is_closed());
    browser.close().await.unwrap();
}

/// Set in the child process [`chrome_exits_cleanly_when_its_owner_is_killed`]
/// starts: the profile its browser uses.
#[cfg(target_os = "linux")]
const OWNER_PROFILE: &str = "EOKA_TEST_OWNER_PROFILE";

#[cfg(target_os = "linux")]
fn process_is_running(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, rest)| !rest.starts_with('Z'))
    })
}

/// The owner of a launched Chrome is `SIGKILL`ed, so no `Drop` runs: Chrome still
/// exits by itself, cleanly enough to release its profile, which launches again.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires Chrome"]
async fn chrome_exits_cleanly_when_its_owner_is_killed() {
    use std::io::BufRead;

    if let Ok(profile) = std::env::var(OWNER_PROFILE) {
        let browser =
            support::browser_with(|c| c.launch.profile = eoka::Profile::durable(&profile)).await;
        let _page = browser.new_page("about:blank").await.unwrap();
        println!("CHROME_PID={}", browser_pid());
        tokio::time::sleep(NEVER * 10).await;
        return;
    }

    let profile = std::env::temp_dir().join(format!("eoka-owner-killed-{}", std::process::id()));
    let mut owner = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "failure_injection::chrome_exits_cleanly_when_its_owner_is_killed",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(OWNER_PROFILE, &profile)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = std::io::BufReader::new(owner.stdout.take().unwrap());
    let chrome = tokio::task::spawn_blocking(move || {
        stdout
            .lines()
            .map_while(Result::ok)
            // libtest's "test ... " prefix shares the line.
            .find_map(|line| line.split_once("CHROME_PID=")?.1.trim().parse::<i32>().ok())
    });
    let chrome = tokio::time::timeout(NEVER, chrome)
        .await
        .expect("the owner never launched Chrome")
        .unwrap()
        .expect("the owner exited without launching Chrome");
    assert!(process_is_running(chrome));

    owner.kill().unwrap();
    owner.wait().unwrap();

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while process_is_running(chrome) {
        assert!(
            std::time::Instant::now() < deadline,
            "Chrome {chrome} outlived its killed owner"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        std::fs::symlink_metadata(profile.join("SingletonLock")).is_err(),
        "Chrome exited without releasing its profile lock"
    );
    let browser = prompt(
        "relaunch",
        Box::pin(support::browser_with(|c| {
            c.launch.profile = eoka::Profile::durable(&profile);
        })),
    )
    .await;
    browser.new_page("about:blank").await.unwrap();
    browser.close().await.unwrap();
    let _ = std::fs::remove_dir_all(&profile);
}

/// The owner of a launched Chrome is killed outright (`TerminateProcess` on
/// Windows), so no `Drop` runs: Chrome still exits, and its profile launches
/// again. Linux checks the same with Chrome's pid and lock in
/// [`chrome_exits_cleanly_when_its_owner_is_killed`]; elsewhere the browser's
/// `DevTools` port going dark shows it exited.
#[cfg(not(target_os = "linux"))]
#[tokio::test]
#[ignore = "requires Chrome"]
async fn chrome_exits_when_its_owner_is_killed() {
    const OWNER_PROFILE: &str = "EOKA_TEST_OWNER_PROFILE";
    if let Ok(profile) = std::env::var(OWNER_PROFILE) {
        let browser =
            support::browser_with(|c| c.launch.profile = eoka::Profile::durable(&profile)).await;
        let _page = browser.new_page("about:blank").await.unwrap();
        println!("OWNER_READY");
        tokio::time::sleep(NEVER * 10).await;
        return;
    }

    let profile = std::env::temp_dir().join(format!("eoka-owner-killed-{}", std::process::id()));
    let mut owner = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "failure_injection::chrome_exits_when_its_owner_is_killed",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(OWNER_PROFILE, &profile)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = std::io::BufReader::new(owner.stdout.take().unwrap());
    let ready = tokio::task::spawn_blocking(move || {
        use std::io::BufRead;
        stdout
            .lines()
            .map_while(Result::ok)
            .any(|line| line.contains("OWNER_READY"))
    });
    assert!(
        tokio::time::timeout(NEVER, ready)
            .await
            .expect("the owner never launched Chrome")
            .unwrap(),
        "the owner exited without launching Chrome"
    );
    let port: u16 = std::fs::read_to_string(profile.join("DevToolsActivePort"))
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let listening = || std::net::TcpStream::connect(("127.0.0.1", port)).is_ok();
    assert!(listening());

    owner.kill().unwrap();
    owner.wait().unwrap();

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while listening() {
        assert!(
            std::time::Instant::now() < deadline,
            "Chrome on port {port} outlived its killed owner"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let browser = prompt(
        "relaunch",
        Box::pin(support::browser_with(|c| {
            c.launch.profile = eoka::Profile::durable(&profile);
        })),
    )
    .await;
    browser.new_page("about:blank").await.unwrap();
    browser.close().await.unwrap();
    let _ = std::fs::remove_dir_all(&profile);
}

/// A profile copied from another machine, or kept across a container restart
/// under a new hostname, carries a lock whose pid means nothing here.
#[cfg(unix)]
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_lock_recorded_on_another_host_does_not_block_launch() {
    let profile = std::env::temp_dir().join(format!("eoka-foreign-lock-{}", std::process::id()));
    std::fs::create_dir_all(&profile).unwrap();
    // A pid that is alive here, so only the host tells the lock is stale.
    let live_pid = std::os::unix::process::parent_id();
    std::os::unix::fs::symlink(
        format!("another-machine-{live_pid}"),
        profile.join("SingletonLock"),
    )
    .unwrap();
    let browser = prompt(
        "launch",
        Box::pin(support::browser_with(|c| {
            c.launch.profile = eoka::Profile::durable(&profile);
        })),
    )
    .await;
    browser.new_page("about:blank").await.unwrap();
    browser.close().await.unwrap();
    let _ = std::fs::remove_dir_all(&profile);
}

/// A page whose script never yields fails each call with `unresponsive` once
/// a liveness probe goes unanswered (~10s), not at the 30s command deadline,
/// and other tabs and closing the tab still work.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_hung_page_fails_unresponsive_and_other_tabs_keep_working() {
    let browser = support::browser().await;
    let hung = browser.new_page("about:blank").await.unwrap();
    let other = browser.new_page("about:blank").await.unwrap();
    hung.eval::<()>("setTimeout(() => { for (;;) {} }, 0)")
        .discard()
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let error = tokio::time::timeout(NEVER, hung.eval::<i64>("1 + 1").into_future())
        .await
        .expect("a hung page waited out the command deadline")
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::Unresponsive, "{error:?}");
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(
        prompt("other tab", other.eval::<i64>("2 + 2").into_future())
            .await
            .unwrap(),
        4
    );
    prompt("close the hung tab", browser.close_tab(hung.target_id()))
        .await
        .unwrap();
    browser.close().await.unwrap();
}
