use crate::support;
use std::time::Duration;

use base64::Engine;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use support::{HttpFixture, Response};

#[tokio::test]
#[ignore = "requires Chrome; local origin and proxy only"]
async fn proxy_credentials_are_not_sent_to_origin_servers() {
    let leaked = Arc::new(AtomicBool::new(false));
    let seen = leaked.clone();
    let origin = HttpFixture::start(move |request| {
        let seen = seen.clone();
        async move {
            if request.headers.contains_key("authorization") {
                seen.store(true, Ordering::SeqCst);
            }
            let mut response = Response::html("authentication denied");
            response.status = "401 Unauthorized";
            response
                .headers
                .push(("WWW-Authenticate".into(), "Basic realm=\"origin\"".into()));
            response
        }
    })
    .await;
    let browser = eoka::Browser::launch_with(|c| {
        c.patch_binary = false;
        // Loopback origins bypass the (unreachable) proxy.
        c.proxy = Some(
            eoka::Proxy::new("http://127.0.0.1:9")
                .with_credentials("fixture-user", "fixture-password"),
        );
        c.cdp_timeout = Duration::from_secs(5);
    })
    .await
    .unwrap();
    let page = browser.new_blank_page().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(8), page.goto(&origin.url))
        .await
        .unwrap()
        .unwrap();
    assert!(!leaked.load(Ordering::SeqCst));
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local proxy only"]
async fn explicit_proxy_challenge_receives_credentials() {
    proxy_challenge(false).await;
}

#[tokio::test]
#[ignore = "requires Chrome; local proxy only"]
async fn a_browser_context_uses_the_proxy_and_its_credentials() {
    proxy_challenge(true).await;
}

async fn proxy_challenge(in_context: bool) {
    let authorized = Arc::new(AtomicBool::new(false));
    let seen = authorized.clone();
    let proxy = HttpFixture::start(move |request| {
        let seen = seen.clone();
        async move {
            let expected = format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode("fixture-user:fixture-password")
            );
            if request.headers.get("proxy-authorization") == Some(&expected) {
                if request.target.contains("eoka-fixture.invalid") {
                    seen.store(true, Ordering::SeqCst);
                }
                Response::html("<title>proxy success</title>")
            } else {
                let mut response = Response::html("authenticate proxy");
                response.status = "407 Proxy Authentication Required";
                response
                    .headers
                    .push(("Proxy-Authenticate".into(), "Basic realm=\"proxy\"".into()));
                response
            }
        }
    })
    .await;
    let browser = eoka::Browser::launch_with(|c| {
        c.patch_binary = false;
        c.proxy = Some(
            eoka::Proxy::new(proxy.url.trim_end_matches('/'))
                .with_credentials("fixture-user", "fixture-password"),
        );
        c.cdp_timeout = Duration::from_secs(5);
    })
    .await
    .unwrap();
    let url = "http://eoka-fixture.invalid/";
    let context = if in_context {
        Some(browser.new_context().await.unwrap())
    } else {
        None
    };
    let page = match &context {
        Some(context) => context.new_page(url).await.unwrap(),
        None => browser.new_page(url).await.unwrap(),
    };
    assert_eq!(page.title().await.unwrap(), "proxy success");
    assert!(authorized.load(Ordering::SeqCst));
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local proxy only"]
async fn connected_browser_answers_proxy_challenges() {
    let proxy = HttpFixture::start(move |request| async move {
        let expected = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode("fixture-user:fixture-password")
        );
        if request.headers.get("proxy-authorization") == Some(&expected) {
            Response::html("<title>proxy success</title>")
        } else {
            let mut response = Response::html("authenticate proxy");
            response.status = "407 Proxy Authentication Required";
            response
                .headers
                .push(("Proxy-Authenticate".into(), "Basic realm=\"proxy\"".into()));
            response
        }
    })
    .await;
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    // The owner routes through the proxy but holds no credentials.
    let owner = eoka::Browser::launch_with(|c| {
        c.patch_binary = false;
        c.mode = eoka::Mode::Plain;
        c.proxy = Some(eoka::Proxy::new(proxy.url.trim_end_matches('/')));
        c.extra_args.push(format!("--remote-debugging-port={port}"));
    })
    .await
    .unwrap();
    let connected = eoka::Browser::connect_port_with_config(
        port,
        eoka::StealthConfig {
            proxy: Some(
                eoka::Proxy::new(proxy.url.trim_end_matches('/'))
                    .with_credentials("fixture-user", "fixture-password"),
            ),
            cdp_timeout: Duration::from_secs(5),
            ..eoka::StealthConfig::live()
        },
    )
    .await
    .unwrap();
    let page = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        connected.new_page("http://eoka-fixture.invalid/"),
    )
    .await
    .expect("connected sessions must answer proxy challenges")
    .unwrap();
    assert_eq!(page.title().await.unwrap(), "proxy success");
    owner.close().await.unwrap();
}
