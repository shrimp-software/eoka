//! Failure injection: Chrome dies, a renderer crashes or is swapped, the
//! connection drops, the event buffer overflows. Each ends in a clear error
//! code within seconds, never a hang, and what survives keeps working.

use crate::support::{self, HttpFixture, Response};
use eoka::{Browser, ErrorCode, Page};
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

async fn text(page: &Page, selector: &str) -> String {
    let element = page.locator(selector).element().await.unwrap();
    element.text().await.unwrap()
}

type Pending = tokio::task::JoinHandle<eoka::Result<()>>;

fn pending_wait(page: &Page) -> Pending {
    let page = page.clone();
    tokio::spawn(async move {
        page.wait_until(eoka::Expectation::visible("#never"))
            .timeout(NEVER)
            .await
            .map(drop)
    })
}

fn pending_eval(page: &Page) -> Pending {
    let page = page.clone();
    tokio::spawn(async move { page.eval::<Value>("new Promise(() => {})").await.map(drop) })
}

/// Pending and later calls all report the lost connection.
async fn assert_transport_dead(
    browser: &Browser,
    page: &Page,
    element: &eoka::Element,
    waiting: Pending,
    evaluating: Pending,
) {
    for (name, task) in [("wait_for", waiting), ("eval", evaluating)] {
        let error = prompt(name, task).await.unwrap().unwrap_err();
        assert_eq!(error.code(), ErrorCode::Transport, "{name}: {error:?}");
    }
    let error = prompt("title", page.title()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Transport, "{error:?}");
    let error = prompt("element text", element.text()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Transport, "{error:?}");
    assert!(!browser.is_connected());
}

/// The processes that `parent` started and that still run.
#[cfg(target_os = "linux")]
fn children(parent: i32) -> Vec<i32> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let stat = std::fs::read_to_string(entry.path().join("stat")).unwrap_or_default();
        // The parent pid is the second field after the parenthesised name.
        let of = stat
            .rsplit_once(") ")
            .and_then(|(_, rest)| rest.split(' ').nth(1));
        if of == Some(parent.to_string().as_str()) {
            found.push(pid);
        }
    }
    found
}

/// The pid of the Chrome browser process this test process launched: the
/// one child of ours without a `--type=` switch.
#[cfg(target_os = "linux")]
fn browser_pid() -> i32 {
    let mut found = children(i32::try_from(std::process::id()).unwrap());
    found.retain(|pid| {
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .is_ok_and(|cmdline| !String::from_utf8_lossy(&cmdline).contains("--type="))
    });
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
    let waiting = pending_wait(&page);
    let evaluating = pending_eval(&page);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(browser.is_connected());

    let status = std::process::Command::new("kill")
        .args(["-9", &browser_pid().to_string()])
        .status()
        .unwrap();
    assert!(status.success());

    assert_transport_dead(&browser, &page, &element, waiting, evaluating).await;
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
    let waiting = pending_wait(&page);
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
    assert_eq!(text(&page, "#p").await, "alive");
    let error = prompt("old element", element.text()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetStale, "{error:?}");
    // The new renderer gets the same stealth setup.
    assert_eq!(page.eval::<Value>(IDENTITY).await.unwrap(), identity);

    // reload recovers a crashed tab too.
    kill_renderer(&page).await;
    tokio::time::timeout(Duration::from_secs(10), page.act(eoka::Action::reload()))
        .await
        .expect("reload after crash hung")
        .unwrap();
    assert_eq!(text(&page, "#p").await, "alive");

    // So does history navigation.
    kill_renderer(&page).await;
    tokio::time::timeout(Duration::from_secs(10), page.act(eoka::Action::back()))
        .await
        .expect("back after crash hung")
        .unwrap();
    assert_eq!(text(&page, "#p").await, "alive");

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
    assert_eq!(text(&page, "#p").await, "alive");
    browser.close().await.unwrap();
}

/// End the page's renderer process, as the OOM killer would, and wait until
/// eoka has seen the crash.
async fn kill_renderer(page: &Page) {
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
    let pid = |page: Page| async move {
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
    assert_eq!(text(&page, "#target").await, "second");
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
    async fn start(upstream: String) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(Mutex::new(Vec::new()));
        let accept = tokio::spawn({
            let connections = connections.clone();
            async move {
                while let Ok((mut client, _)) = listener.accept().await {
                    let upstream = upstream.clone();
                    let task = tokio::spawn(async move {
                        let mut chrome = tokio::net::TcpStream::connect(upstream).await.unwrap();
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
    let owner = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let address = owner.endpoint().unwrap().split('/').nth(2).unwrap();
    let relay = Relay::start(address.to_owned()).await;
    let browser = Browser::connect(relay.port).await.unwrap();
    let fixture = HttpFixture::html("<p id=p>alive</p>").await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let element = page.locator("#p").element().await.unwrap();
    let waiting = pending_wait(&page);
    let evaluating = pending_eval(&page);
    tokio::time::sleep(Duration::from_millis(300)).await;

    relay.cut();

    assert_transport_dead(&browser, &page, &element, waiting, evaluating).await;
    prompt("close", browser.close()).await.unwrap();

    // The browser on the other side is untouched.
    let page = owner.new_page(&fixture.url).await.unwrap();
    assert_eq!(text(&page, "#p").await, "alive");
    owner.close().await.unwrap();
}

// Nobody can release a key once the connection is gone, so what was typed
// must not leave Chrome treating Shift as held for the next client.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_connection_dropped_among_capitals_leaves_no_shift_for_the_next_client() {
    let owner = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let address = owner.endpoint().unwrap().split('/').nth(2).unwrap();
    let page = owner.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<input id=f>';window.last='';f.onkeydown=e=>last=`${e.key} ${e.shiftKey}`")
        .discard()
        .await
        .unwrap();
    for _ in 0..3 {
        let relay = Relay::start(address.to_owned()).await;
        let browser = Browser::connect(relay.port).await.unwrap();
        let remote = browser.attach_page(page.target_id()).await.unwrap();
        page.eval("f.value=''").discard().await.unwrap();
        let typing = tokio::spawn(remote.locator("#f").fill("A".repeat(50_000)).into_future());
        tokio::time::timeout(NEVER, async {
            while page.eval::<u32>("f.value.length").await.unwrap() < 5 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        relay.cut();
        prompt("fill", typing).await.unwrap().unwrap_err();
        page.act(eoka::Action::press_key("z")).await.unwrap();
        assert_eq!(page.eval::<String>("last").await.unwrap(), "z false");
        prompt("close", browser.close()).await.unwrap();
    }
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
    assert_eq!(text(&page, "#done").await, "slow");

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
const OWNER_PROFILE: &str = "EOKA_TEST_OWNER_PROFILE";

/// What [`chrome_is_running`] probes: Chrome's pid on Linux, so the lock is
/// checked after the real exit; elsewhere its `DevTools` port.
#[cfg(target_os = "linux")]
fn chrome_id(_profile: &str) -> String {
    browser_pid().to_string()
}

#[cfg(not(target_os = "linux"))]
fn chrome_id(profile: &str) -> String {
    let file = std::path::Path::new(profile).join("DevToolsActivePort");
    let ports = std::fs::read_to_string(file).unwrap();
    ports.lines().next().unwrap().trim().to_owned()
}

#[cfg(target_os = "linux")]
fn chrome_is_running(pid: &str) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, rest)| !rest.starts_with('Z'))
    })
}

#[cfg(not(target_os = "linux"))]
fn chrome_is_running(port: &str) -> bool {
    std::net::TcpStream::connect(format!("127.0.0.1:{port}")).is_ok()
}

/// The owner of a launched Chrome is killed outright (`SIGKILL`, or
/// `TerminateProcess` on Windows), so no `Drop` runs: Chrome still exits by
/// itself, cleanly enough to release its profile, which launches again.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn chrome_exits_cleanly_when_its_owner_is_killed() {
    use std::io::BufRead;

    if let Ok(profile) = std::env::var(OWNER_PROFILE) {
        let browser =
            support::launch(|c| c.launch.profile = eoka::Profile::durable(&profile)).await;
        let _page = browser.new_page("about:blank").await.unwrap();
        println!("CHROME_ID={}", chrome_id(&profile));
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
            .find_map(|line| Some(line.split_once("CHROME_ID=")?.1.trim().to_owned()))
    });
    let chrome = tokio::time::timeout(NEVER, chrome)
        .await
        .expect("the owner never launched Chrome")
        .unwrap()
        .expect("the owner exited without launching Chrome");
    assert!(chrome_is_running(&chrome));

    owner.kill().unwrap();
    owner.wait().unwrap();

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while chrome_is_running(&chrome) {
        assert!(
            std::time::Instant::now() < deadline,
            "Chrome {chrome} outlived its killed owner"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    #[cfg(target_os = "linux")]
    assert!(
        std::fs::symlink_metadata(profile.join("SingletonLock")).is_err(),
        "Chrome exited without releasing its profile lock"
    );
    let browser = prompt(
        "relaunch",
        Box::pin(support::launch(|c| {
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
        Box::pin(support::launch(|c| {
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
    let (read, wait, click) = tokio::time::timeout(
        NEVER,
        futures_util::future::join3(
            hung.eval::<i64>("1 + 1").into_future(),
            hung.wait_until(eoka::Expectation::visible("#never"))
                .timeout(NEVER * 2)
                .into_future(),
            hung.locator("#never")
                .click()
                .timeout(NEVER * 2)
                .into_future(),
        ),
    )
    .await
    .expect("a hung page waited out the command deadline");
    for error in [
        read.unwrap_err(),
        wait.unwrap_err(),
        click.map(drop).unwrap_err(),
    ] {
        assert_eq!(error.code(), ErrorCode::Unresponsive, "{error:?}");
    }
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

/// Processes that get about a quarter of the processor time they ask for, as
/// on a small shared machine. Dropping it lets them run again.
#[cfg(target_os = "linux")]
struct Starved {
    pids: String,
    throttle: std::process::Child,
}

#[cfg(target_os = "linux")]
impl Starved {
    async fn renderers(page: &Page) -> Self {
        let info: Value = page
            .session()
            .transport()
            .send("SystemInfo.getProcessInfo", &json!({}))
            .await
            .unwrap();
        let processes = info["processInfo"].as_array().unwrap().iter();
        let pids: Vec<_> = processes
            .filter(|process| process["type"] == "renderer")
            .map(|process| process["id"].to_string())
            .collect();
        let pids = pids.join(" ");
        let turns = format!(
            "while kill -STOP {pids}; do sleep 0.06; kill -CONT {pids}; sleep 0.02; done 2>&-"
        );
        let throttle = std::process::Command::new("sh")
            .args(["-c", &turns])
            .spawn()
            .unwrap();
        Self { pids, throttle }
    }
}

#[cfg(target_os = "linux")]
impl Drop for Starved {
    fn drop(&mut self) {
        let _ = self.throttle.kill();
        let _ = self.throttle.wait();
        let _ = std::process::Command::new("sh")
            .args(["-c", &format!("kill -CONT {}", self.pids)])
            .status();
    }
}

/// On a machine that gives a page little processor time, a call waits for a
/// long script to end instead of failing `unresponsive` after 10s. A page that
/// is really stuck still fails then, next to the busy one.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_page_short_of_processor_time_is_waited_for_and_a_stuck_one_beside_it_is_not() {
    let fixture = HttpFixture::start(|request| async move {
        if request.target == "/never" {
            std::future::pending::<()>().await;
        }
        Response::html("<p>ready</p>")
    })
    .await;
    let browser = support::launch(|_| {}).await;
    let busy = browser.new_page("about:blank").await.unwrap();
    let stuck = browser.new_page(&fixture.url).await.unwrap();
    let starved = Starved::renderers(&busy).await;
    busy.eval::<()>(
        "setTimeout(() => {
            const end = performance.now() + 12000;
            while (performance.now() < end);
            document.title = 'worked';
        }, 0)",
    )
    .discard()
    .await
    .unwrap();
    // Blocks the page without running script, as a frozen renderer would.
    stuck
        .eval::<()>(
            "setTimeout(() => {
                const request = new XMLHttpRequest();
                request.open('GET', '/never', false);
                request.send();
            }, 0)",
        )
        .discard()
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let busy = async {
        let title = busy.eval::<String>("document.title").await;
        (title, started.elapsed())
    };
    let stuck = async {
        let answer = stuck.eval::<i64>("1 + 1").await;
        (answer, started.elapsed())
    };
    let ((title, worked), (answer, gave_up)) = tokio::join!(busy, stuck);
    drop(starved);
    assert_eq!(title.unwrap(), "worked", "{worked:?}");
    assert!(
        worked > Duration::from_secs(10),
        "nothing to wait for: {worked:?}"
    );
    let error = answer.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Unresponsive, "{error:?}");
    assert!(gave_up < Duration::from_secs(20), "{gave_up:?}");
    browser.close().await.unwrap();
}

/// A server that takes longer than eoka gives a page that hangs: only the
/// caller's deadline ends an action or a wait while the navigation is pending.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_slow_server_is_waited_for_until_the_callers_deadline() {
    const SLOW: Duration = Duration::from_secs(12);
    let fixture = HttpFixture::start(|request| async move {
        match request.target.as_str() {
            "/slow" => {
                tokio::time::sleep(SLOW).await;
                Response::html("<p id=msg>Done</p><button onclick=\"this.textContent='Pressed'\">Next</button>")
            }
            "/silent" => std::future::pending().await,
            _ => Response::html("<a href=/slow>Go</a> <a id=silent href=/silent>Never</a>"),
        }
    })
    .await;
    let browser = support::browser().await;
    let done = || eoka::Expectation::text("#msg", "Done");
    let expects = async {
        let page = browser.new_page(&fixture.url).await.unwrap();
        let click = page.locator("text:Go").click().expect(done());
        click.timeout(NEVER * 2).await.unwrap();
    };
    let next_action = async {
        let page = browser.new_page(&fixture.url).await.unwrap();
        page.locator("text:Go").click().await.unwrap();
        let next = page.locator("role:button:Next").click();
        next.expect(eoka::Expectation::text("button", "Pressed"))
            .timeout(NEVER * 2)
            .await
            .unwrap();
    };
    let wait = async {
        let page = browser.new_page(&fixture.url).await.unwrap();
        page.locator("text:Go").click().await.unwrap();
        page.wait_until(done()).timeout(NEVER * 2).await.unwrap();
    };
    let silent = async {
        let page = browser.new_page(&fixture.url).await.unwrap();
        let click = page.locator("#silent").click().expect(done());
        let error = click.timeout(SLOW).await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::ActionTimeout, "{error}");
        assert!(error.message().contains("/silent"), "{error}");
    };
    let silent_wait = async {
        let page = browser.new_page(&fixture.url).await.unwrap();
        page.locator("#silent").click().await.unwrap();
        let error = page.wait_until(done()).timeout(SLOW).await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::Timeout, "{error}");
        assert!(error.message().contains("/silent"), "{error}");
        // The documented limit of a plain read.
        let error = page.eval::<i64>("1").await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::Unresponsive, "{error}");
    };
    Box::pin(futures_util::future::join5(
        expects,
        next_action,
        wait,
        silent,
        silent_wait,
    ))
    .await;
    browser.close().await.unwrap();
}

/// The parent of process `pid`.
#[cfg(target_os = "linux")]
fn parent(pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(") ")?.1.split(' ').nth(1)?.parse().ok()
}

/// The graphics process of the Chrome whose browser process is `browser`.
#[cfg(target_os = "linux")]
async fn graphics_pid(browser: i32) -> i32 {
    let find = || {
        let entries = std::fs::read_dir("/proc").unwrap().flatten();
        let mut pids = entries.filter_map(|e| e.file_name().to_string_lossy().parse::<i32>().ok());
        pids.find(|&pid| {
            let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            // Chrome starts it itself or through its zygotes.
            String::from_utf8_lossy(&line).contains("--type=gpu-process")
                && std::iter::successors(Some(pid), |&pid| parent(pid)).any(|up| up == browser)
        })
    };
    for _ in 0..200 {
        if let Some(pid) = find() {
            return pid;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("Chrome started no graphics process");
}

#[cfg(target_os = "linux")]
fn signal(pid: i32, signal: &str) -> bool {
    let kill = std::process::Command::new("kill")
        .args([signal, &pid.to_string()])
        .status();
    kill.is_ok_and(|status| status.success())
}

/// Stops Chrome's graphics process. Chrome may replace the one found before the
/// signal reaches it, as it does while it starts.
#[cfg(target_os = "linux")]
async fn stop_graphics() -> i32 {
    for _ in 0..50 {
        let graphics = graphics_pid(browser_pid()).await;
        if signal(graphics, "-STOP") {
            return graphics;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no graphics process took the signal");
}

// Regression: raw input does not wait for the page's first paint, and Chrome
// dropped it and acknowledged it where the graphics process was held up.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires headed Chrome and DISPLAY"]
async fn raw_input_before_the_first_paint_arrives() {
    let server = support::HttpFixture::html(
        r#"<body style="margin:0"><button autofocus style="width:200px;height:60px"
        onclick="out.textContent += 'c'" onkeydown="out.textContent += event.key">Go</button><p id="out"></p>"#,
    )
    .await;
    let browser = support::launch(|c| c.launch.headless = false).await;
    let page = browser.new_page(&server.url).await.unwrap();
    for round in 0..4 {
        let graphics = stop_graphics().await;
        let resume = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            signal(graphics, "-CONT");
        });
        let sent = async {
            page.goto(&server.url).await?;
            page.mouse().click(50.0, 30.0).await?;
            page.keyboard().press("k").await
        }
        .await;
        // Chrome may have replaced the process, as it does while it starts.
        resume.await.unwrap();
        sent.unwrap();
        page.wait_until(eoka::Expectation::text("#out", "ck"))
            .timeout(Duration::from_secs(3))
            .await
            .unwrap_or_else(|error| panic!("round {round}: {error:?}"));
    }
    browser.close().await.unwrap();
}

// Regression: Chrome drops a press that comes before the page's first paint.
// Where the graphics process was slow to start, as in the first headed window
// of a busy machine, one first click in four was lost, and reported as sent.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires headed Chrome and DISPLAY"]
async fn a_first_click_waits_for_a_slow_first_paint() {
    let server = support::HttpFixture::html(
        r#"<button onclick="out.textContent = 'clicked'">Go</button><p id="out">pending</p>"#,
    )
    .await;
    for round in 0..4 {
        let browser = support::launch(|c| c.launch.headless = false).await;
        let graphics = stop_graphics().await;
        let resume = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            signal(graphics, "-CONT");
        });
        let page = browser.new_page(&server.url).await.unwrap();
        let clicked = page
            .locator("role:button:Go")
            .click()
            .expect(eoka::Expectation::text("#out", "clicked"))
            .timeout(Duration::from_secs(12))
            .await;
        // Chrome may have replaced the process, as it does while it starts.
        resume.await.unwrap();
        clicked.unwrap_or_else(|error| panic!("round {round}: {error:?}"));
        browser.close().await.unwrap();
    }
}

/// All of Chrome stands still, as on a computer that sleeps, until dropped.
#[cfg(target_os = "linux")]
struct Stopped(Vec<i32>);

#[cfg(target_os = "linux")]
impl Stopped {
    fn chrome() -> Self {
        let mut processes = vec![browser_pid()];
        let mut next = 0;
        while let Some(parent) = processes.get(next) {
            processes.extend(children(*parent));
            next += 1;
        }
        let stopped = Self(processes);
        stopped.signal("-STOP");
        stopped
    }

    fn signal(&self, signal: &str) {
        // Fails for one that has ended meanwhile.
        let kill = std::process::Command::new("kill")
            .arg(signal)
            .args(self.0.iter().map(i32::to_string))
            .stderr(std::process::Stdio::null())
            .status();
        kill.unwrap();
    }
}

#[cfg(target_os = "linux")]
impl Drop for Stopped {
    fn drop(&mut self) {
        self.signal("-CONT");
    }
}

/// Regression: a tab whose turn at the front of the window had ended took it
/// for its own still, and the tabs hid one another until their deadline.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires Chrome"]
async fn tabs_of_one_window_click_soon_after_chrome_stood_still() {
    let browser = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let fixture = HttpFixture::html("<button>Go</button>").await;
    let mut pages = Vec::new();
    for _ in 0..5 {
        pages.push(browser.new_page(&fixture.url).await.unwrap());
    }
    // Each in its turn, so that eoka knows that they share the window.
    for page in &pages {
        page.locator("button").click().await.unwrap();
    }
    let went_on = tokio::sync::watch::Sender::new(false);
    let mut clicks = tokio::task::JoinSet::new();
    for page in pages {
        let went_on = went_on.subscribe();
        clicks.spawn(async move {
            loop {
                let last = *went_on.borrow();
                if page.locator("button").click().await.is_ok() && last {
                    break;
                }
            }
        });
    }
    // In the middle of their first clicks.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let stopped = Stopped::chrome();
    tokio::time::sleep(Duration::from_secs(12)).await;
    drop(stopped);
    went_on.send_replace(true);
    let clicked = tokio::time::timeout(Duration::from_secs(15), clicks.join_all()).await;
    assert!(clicked.is_ok(), "the tabs still hide one another");
    browser.close().await.unwrap();
}

/// Regression: once the pipe to Chrome was full, eoka gave the browser up.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_chrome_that_stood_still_with_a_full_pipe_is_kept() {
    let browser = support::launch(|c| c.cdp_timeout = Duration::from_secs(1)).await;
    let page = browser.new_page("about:blank").await.unwrap();
    let stopped = Stopped::chrome();
    // More than a pipe holds.
    let long = format!("'{}'.length", "x".repeat(1 << 20));
    for _ in 0..2 {
        assert!(page.eval::<u32>(&long).await.is_err());
    }
    drop(stopped);
    let started = tokio::time::Instant::now();
    while page.eval::<u32>(&long).await.ok() != Some(1 << 20) {
        assert!(browser.is_connected(), "given up");
        assert!(started.elapsed() < Duration::from_secs(20), "no answer");
    }
    browser.close().await.unwrap();
}

/// Regression: a key that a busy page let nobody release kept the tab from
/// every later action. What the caller has pressed since is still theirs.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_action_releases_what_the_one_before_could_not() {
    let browser = support::launch(|c| c.cdp_timeout = Duration::from_secs(1)).await;
    let fixture = HttpFixture::html(
        "<input id=busy><input id=next><script>let ups='';\
         busy.onkeydown=()=>{const end=Date.now()+4000;while(Date.now()<end);};\
         onkeyup=e=>ups+=e.key</script>",
    )
    .await;
    for caller_presses in [false, true] {
        let page = browser.new_page(&fixture.url).await.unwrap();
        page.locator("#busy").focus().await.unwrap();
        page.act(eoka::Action::press_key("a")).await.unwrap_err();
        // Once the page answers again.
        while page.eval::<()>("next.focus()").discard().await.is_err() {}
        if caller_presses {
            page.keyboard().down("b").await.unwrap();
        }
        let filled = page.locator("#next").fill("text").await;
        if caller_presses {
            let error = filled.unwrap_err();
            assert_eq!(error.code(), ErrorCode::InputState, "{error:?}");
            assert!(!page.eval::<String>("ups").await.unwrap().contains('b'));
            page.release_all_inputs().await.unwrap();
            page.locator("#next").fill("text").await.unwrap();
        } else {
            filled.unwrap();
        }
        let ups: String = page.eval("ups").await.unwrap();
        assert!(ups.contains('a'), "{ups}");
    }
    browser.close().await.unwrap();
}
