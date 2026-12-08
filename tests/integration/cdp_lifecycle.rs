use crate::support;

use eoka::cdp::CdpEvent;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use support::{HttpFixture, Response};

#[tokio::test]
#[ignore = "requires Chrome"]
async fn commands_on_a_closed_tab_fail_at_detachment_not_at_the_deadline() {
    let browser = support::browser().await;
    let page = browser.new_page("about:blank").await.unwrap();
    let transport = page.session().transport().clone();
    let session = page.session().session_id().to_owned();
    let never = tokio::spawn({
        let transport = transport.clone();
        let session = session.clone();
        async move {
            transport
                .send_to_session::<_, Value>(
                    session.as_str(),
                    "Runtime.evaluate",
                    &json!({"expression":"new Promise(() => {})","awaitPromise":true}),
                )
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let started = Instant::now();
    // Bypass eoka's close path, as when the site or a crash closes the tab.
    transport
        .send::<_, Value>("Target.closeTarget", &json!({"targetId": page.target_id()}))
        .await
        .unwrap();
    let error = never.await.unwrap().unwrap_err();
    assert!(
        matches!(error.cdp_context(), Some((_, Some(-32001)))),
        "{error:?}"
    );
    assert_eq!(error.code(), eoka::ErrorCode::TargetClosed, "{error:?}");
    let later = page.eval::<i64>("1").await.unwrap_err();
    assert_eq!(later.code(), eoka::ErrorCode::TargetClosed, "{later:?}");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn launched_browsers_filter_cdp_only_in_stealth_mode() {
    let filtered = support::browser().await;
    let page = filtered.new_page("about:blank").await.unwrap();
    let error = page
        .session()
        .send::<_, Value>("Runtime.enable", &json!({}))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("filter_cdp"), "{error}");
    filtered.close().await.unwrap();

    let open = support::browser_with(|c| c.mode = eoka::Mode::Plain).await;
    let page = open.new_page("about:blank").await.unwrap();
    let mut events = page.session().transport().subscribe();
    page.session()
        .send::<_, Value>("Runtime.enable", &json!({}))
        .await
        .unwrap();
    // The command really reached Chrome: it reports existing contexts.
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let CdpEvent { method, .. } = &*events.recv().await.unwrap();
            if method == "Runtime.executionContextCreated" {
                break;
            }
        }
    })
    .await
    .expect("Runtime.enable must be sent in Mode::Plain");
    open.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local header fixture"]
async fn clearing_headers_does_not_re_enable_disabled_network_capture() {
    let fixture = HttpFixture::start(|request| async move {
        Response::html(
            request
                .headers
                .get("x-fixture-secret")
                .map_or("absent", String::as_str),
        )
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    support::set_network_domain(&page, true).await;
    support::set_network_domain(&page, false).await;
    page.set_extra_headers(std::collections::HashMap::new())
        .await
        .unwrap();
    let mut events = page.session().transport().subscribe();
    page.goto(format!("{}after-clear", fixture.url))
        .await
        .unwrap();
    assert_eq!(page.text().await.unwrap().trim(), "absent");
    let session = page.session().session_id().to_owned();
    while let Ok(event) = events.try_recv() {
        let CdpEvent {
            method, session_id, ..
        } = &*event;
        assert!(
            !(method.starts_with("Network.") && session_id.as_ref() == Some(&session)),
            "clearing headers re-enabled Network: {method}"
        );
    }
    // Setting headers still works: Chrome applies them only with Network enabled.
    page.goto(format!("{}with-header", fixture.url))
        .headers([("X-Fixture-Secret", "present")])
        .await
        .unwrap();
    assert!(page.text().await.unwrap().contains("present"));
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local header fixture"]
async fn headers_cleared_while_network_is_disabled_stay_cleared_after_re_enabling() {
    let fixture = HttpFixture::start(|request| async move {
        Response::html(
            request
                .headers
                .get("x-fixture-secret")
                .map_or("absent", String::as_str),
        )
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    page.set_extra_headers(std::collections::HashMap::from([(
        "X-Fixture-Secret".into(),
        "secret".into(),
    )]))
    .await
    .unwrap();
    page.goto(format!("{}set", fixture.url)).await.unwrap();
    assert!(page.text().await.unwrap().contains("secret"));
    support::set_network_domain(&page, false).await;
    // Cleared without enabling Network; Chrome must still store the empty set.
    page.set_extra_headers(std::collections::HashMap::new())
        .await
        .unwrap();
    support::set_network_domain(&page, true).await;
    page.goto(format!("{}re-enabled", fixture.url))
        .await
        .unwrap();
    assert_eq!(page.text().await.unwrap().trim(), "absent");
    browser.close().await.unwrap();
}
