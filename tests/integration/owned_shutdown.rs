use crate::support;
use eoka::{Browser, SessionCookie};
use std::path::PathBuf;

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "eoka-shutdown-{}-{}",
            std::process::id(),
            fastrand::u64(..)
        ));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .unwrap();
        }
        #[cfg(not(unix))]
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
#[ignore = "requires headed Chrome and DISPLAY; verifies owned live shutdown and profile persistence"]
async fn owned_live_close_flushes_netlog_and_persistent_cookies() {
    let directory = Directory::new();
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
    let mut cookie = SessionCookie::new("shutdown-fixture", "fixture-only", "fixture.invalid");
    cookie.secure = true;
    cookie.http_only = true;
    cookie.same_site = Some("Lax".into());
    cookie.expires = Some(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64()
            + 3600.0,
    );
    page.set_cookies(vec![cookie]).await.unwrap();
    let before: serde_json::Value = page
        .session()
        .send(
            "Network.getCookies",
            &serde_json::json!({"urls":["https://fixture.invalid/"]}),
        )
        .await
        .unwrap();
    assert_eq!(before["cookies"][0]["value"], "fixture-only");
    browser.close().await.unwrap();
    let document = serde_json::from_slice::<serde_json::Value>(&std::fs::read(&netlog).unwrap());
    assert!(
        document.is_ok(),
        "owned shutdown must flush a complete NetLog: {:?}",
        document.err()
    );
    let browser = launch(false).await.unwrap();
    let page = browser.new_blank_page().await.unwrap();
    let cookies: serde_json::Value = page
        .session()
        .send(
            "Network.getCookies",
            &serde_json::json!({"urls":["https://fixture.invalid/"]}),
        )
        .await
        .unwrap();
    browser.close().await.unwrap();
    assert_eq!(cookies["cookies"][0]["value"], "fixture-only");
}

#[tokio::test]
#[ignore = "requires Chrome; closes only the owned browser"]
async fn borrowed_close_never_terminates_owner_even_with_nonlive_config() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let owner = support::pinned(|c| {
        c.mode = eoka::Mode::Plain;
        c.launch
            .extra_args
            .push(format!("--remote-debugging-port={port}"));
    })
    .await
    .unwrap();
    let borrowed = Browser::connect(port)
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
    let directory = Directory::new();
    let profile = directory.0.join("profile");
    let launch = || {
        let profile = profile.clone();
        support::pinned(move |c| {
            c.mode = eoka::Mode::Plain;
            c.launch.profile = eoka::Profile::durable(&profile);
        })
    };
    let read = |page: eoka::Page| async move {
        let cookies: serde_json::Value = page
            .session()
            .send(
                "Network.getCookies",
                &serde_json::json!({"urls":["https://fixture.invalid/"]}),
            )
            .await
            .unwrap();
        cookies["cookies"][0]["value"].clone()
    };
    let browser = launch().await.unwrap();
    let page = browser.new_blank_page().await.unwrap();
    let mut cookie = SessionCookie::new("dropped-owner", "kept", "fixture.invalid");
    cookie.secure = true;
    cookie.expires = Some(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64()
            + 3600.0,
    );
    page.set_cookies(vec![cookie]).await.unwrap();
    drop(page);
    let started = std::time::Instant::now();
    drop(browser);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "a dropped owner waited {:?} for Chrome",
        started.elapsed()
    );
    let browser = launch().await.unwrap();
    let value = read(browser.new_blank_page().await.unwrap()).await;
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
