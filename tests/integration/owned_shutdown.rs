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
