use crate::support;
use eoka::{Browser, Page, SessionCookie};

/// The value Chrome holds for the first cookie of `fixture.invalid`.
async fn cookie_value(page: &Page) -> serde_json::Value {
    let cookies: serde_json::Value = page
        .session()
        .send(
            "Network.getCookies",
            &serde_json::json!({"urls":["https://fixture.invalid/"]}),
        )
        .await
        .unwrap();
    cookies["cookies"][0]["value"].clone()
}

/// A secure cookie of `fixture.invalid` that expires in an hour.
fn durable_cookie(name: &str, value: &str) -> SessionCookie {
    let mut cookie = SessionCookie::new(name, value, "fixture.invalid");
    cookie.secure = true;
    cookie.expires = Some(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64()
            + 3600.0,
    );
    cookie
}

#[tokio::test]
#[ignore = "requires headed Chrome and DISPLAY; verifies owned live shutdown and profile persistence"]
async fn owned_live_close_flushes_netlog_and_persistent_cookies() {
    let directory = support::Directory::new();
    let profile = directory.0.join("profile");
    let netlog = directory.0.join("netlog.json");
    let launch = |log: bool| {
        let profile = profile.clone();
        let netlog = netlog.clone();
        support::pinned(move |c| {
            c.mode = eoka::Mode::Plain;
            c.launch.headless = false;
            c.launch.profile = eoka::Profile::durable(&profile);
            if log {
                c.launch
                    .extra_args
                    .push(format!("--log-net-log={}", netlog.display()));
            }
        })
    };
    let browser = launch(true).await.unwrap();
    let page = browser.new_blank_page().await.unwrap();
    let mut cookie = durable_cookie("shutdown-fixture", "fixture-only");
    cookie.http_only = true;
    cookie.same_site = Some("Lax".into());
    page.set_cookies(vec![cookie]).await.unwrap();
    assert_eq!(cookie_value(&page).await, "fixture-only");
    browser.close().await.unwrap();
    let document = serde_json::from_slice::<serde_json::Value>(&std::fs::read(&netlog).unwrap());
    assert!(
        document.is_ok(),
        "owned shutdown must flush a complete NetLog: {:?}",
        document.err()
    );
    let browser = launch(false).await.unwrap();
    let page = browser.new_blank_page().await.unwrap();
    let value = cookie_value(&page).await;
    browser.close().await.unwrap();
    assert_eq!(value, "fixture-only");
}

#[tokio::test]
#[ignore = "requires Chrome; closes only the owned browser"]
async fn borrowed_close_never_terminates_owner_even_with_nonlive_config() {
    let owner = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let borrowed = Browser::connect(owner.endpoint().unwrap())
        .stealth(eoka::Stealth::default(), eoka::Viewport::default())
        .await
        .unwrap();
    borrowed.close().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let version = owner.version().await;
    owner.close().await.unwrap();
    assert!(
        version.is_ok(),
        "borrowed close terminated the owned browser"
    );
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires Chrome; verifies a dropped owner keeps durable cookies"]
async fn dropping_an_owned_browser_keeps_durable_cookies() {
    let directory = support::Directory::new();
    let profile = directory.0.join("profile");
    let launch = || {
        let profile = profile.clone();
        support::pinned(move |c| {
            c.mode = eoka::Mode::Plain;
            c.launch.profile = eoka::Profile::durable(&profile);
        })
    };
    let browser = launch().await.unwrap();
    let page = browser.new_blank_page().await.unwrap();
    page.set_cookies(vec![durable_cookie("dropped-owner", "kept")])
        .await
        .unwrap();
    drop(page);
    let started = std::time::Instant::now();
    drop(browser);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "a dropped owner waited {:?} for Chrome",
        started.elapsed()
    );
    let browser = launch().await.unwrap();
    let value = cookie_value(&browser.new_blank_page().await.unwrap()).await;
    browser.close().await.unwrap();
    assert_eq!(value, "kept", "dropping the owner lost a durable cookie");
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires Chrome; verifies a dropped pipe-only owner closes Chrome"]
async fn dropping_a_pipe_browser_closes_chrome_without_killing_it() {
    let browser = crate::support::launch(|_| {}).await;
    let page = browser.new_blank_page().await.unwrap();
    assert_eq!(page.eval::<i32>("1 + 1").await.unwrap(), 2);
    drop(page);
    let started = std::time::Instant::now();
    drop(browser);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "Chrome did not close on its own within {:?}",
        started.elapsed()
    );
}

/// Sends `signal` to the storage process of the Chrome that runs on `profile`.
#[cfg(target_os = "linux")]
fn signal_storage(profile: &std::path::Path, signal: &str) -> usize {
    let profile = format!("--user-data-dir={}", profile.display());
    let mut found = 0;
    for process in std::fs::read_dir("/proc").unwrap().flatten() {
        let command = std::fs::read(process.path().join("cmdline")).unwrap_or_default();
        let command = String::from_utf8_lossy(&command);
        if command.contains(&profile) && command.contains("storage.mojom.StorageService") {
            let sent = std::process::Command::new("kill")
                .arg(signal)
                .arg(process.file_name())
                .status();
            assert!(sent.unwrap().success());
            found += 1;
        }
    }
    found
}

#[cfg(target_os = "linux")]
fn on_profile(profile: &std::path::Path) -> eoka::Launch {
    support::pinned(|c| c.launch.profile = eoka::Profile::durable(profile))
}

/// A busy machine may leave Chrome's storage process without a turn until
/// Chrome has exited.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires Chrome; stops its storage process for a moment"]
async fn a_close_keeps_local_storage_that_a_slow_storage_process_has_yet_to_write() {
    let fixture = support::HttpFixture::html("<p>storage</p>").await;
    let directory = support::Directory::new();
    let profile = directory.0.join("profile");
    for round in 0..3 {
        let browser = on_profile(&profile).await.unwrap();
        // A tab whose renderer is gone or hangs has no part in it.
        let crashed = browser.new_blank_page().await.unwrap();
        let _ = crashed.goto("chrome://kill").await;
        let page = browser.new_page(&fixture.url).await.unwrap();
        // Also loads the storage: later the page could not.
        let kept: i32 = page.eval("+(localStorage.kept ?? -1)").await.unwrap();
        assert_eq!(kept, round - 1);
        assert_eq!(signal_storage(&profile, "-STOP"), 1, "storage process");
        page.eval(&format!(
            "localStorage.kept = {round}; setTimeout(() => {{ for (;;); }})"
        ))
        .discard()
        .await
        .unwrap();
        let resume = async {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            signal_storage(&profile, "-CONT");
        };
        let (closed, ()) = tokio::join!(browser.close(), resume);
        closed.unwrap();
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires Chrome; stops its storage process"]
async fn a_storage_process_that_never_answers_does_not_keep_the_browser_open() {
    let directory = support::Directory::new();
    let profile = directory.0.join("profile");
    let browser = on_profile(&profile).await.unwrap();
    browser.new_blank_page().await.unwrap();
    assert_eq!(signal_storage(&profile, "-STOP"), 1, "storage process");
    let started = std::time::Instant::now();
    browser.close().await.unwrap();
    // The wait itself is 2s; Chrome gets 5s to exit after it.
    let took = started.elapsed();
    // Chrome is gone. A stopped process it left behind ends once it runs again.
    signal_storage(&profile, "-CONT");
    assert!(took < std::time::Duration::from_secs(20), "{took:?}");
}

/// The main processes of the Chromes that run under `root`.
#[cfg(target_os = "linux")]
fn chromes_under(root: &std::path::Path) -> Vec<String> {
    let profile = format!("--user-data-dir={}", root.display());
    let mut found = Vec::new();
    for process in std::fs::read_dir("/proc").unwrap().flatten() {
        let command = std::fs::read(process.path().join("cmdline")).unwrap_or_default();
        let command = String::from_utf8_lossy(&command);
        if command.contains(&profile) && !command.contains("--type=") {
            found.push(process.file_name().into_string().unwrap());
        }
    }
    found
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires Chrome; stops the owned Chrome"]
async fn closing_a_chrome_that_hangs_does_not_wait_for_the_command_timeout() {
    use std::time::Duration;
    let root = support::Directory::new();
    let browser = support::launch(|config| {
        config.cdp_timeout = Duration::from_secs(3600);
        config.launch.runtime_dir = Some(root.0.clone());
    })
    .await;
    let _page = browser.new_blank_page().await.unwrap();
    let chromes = chromes_under(&root.0);
    assert_eq!(chromes.len(), 1, "{chromes:?}");
    let stopped = std::process::Command::new("kill")
        .args(["-STOP", &chromes[0]])
        .status();
    assert!(stopped.unwrap().success());

    let closed = tokio::time::timeout(Duration::from_secs(120), browser.close()).await;
    if closed.is_err() {
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &chromes[0]])
            .status();
    }
    closed.expect("close waited for a stopped Chrome").unwrap();
    assert_eq!(chromes_under(&root.0), Vec::<String>::new());
    let left: Vec<_> = std::fs::read_dir(&root.0).unwrap().flatten().collect();
    assert!(left.is_empty(), "{left:?}");
}
