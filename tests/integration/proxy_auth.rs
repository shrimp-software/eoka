use crate::support;
use std::time::Duration;

use base64::Engine;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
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
    let browser = support::pinned(|c| {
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

/// A proxy that wants `fixture-user:fixture-password`, and notes in `seen` an
/// authorized request for `eoka-fixture.invalid`.
async fn authenticating_proxy(seen: Arc<AtomicBool>) -> HttpFixture {
    HttpFixture::start(move |request| {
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
    .await
}

async fn proxy_challenge(in_context: bool) {
    let authorized = Arc::new(AtomicBool::new(false));
    let proxy = authenticating_proxy(authorized.clone()).await;
    let browser = support::pinned(|c| {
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
    let proxy = authenticating_proxy(Arc::default()).await;
    // The owner routes through the proxy but holds no credentials.
    let owner = support::launch(|c| {
        c.mode = eoka::Mode::Plain;
        c.proxy = Some(eoka::Proxy::new(proxy.url.trim_end_matches('/')));
    })
    .await;
    let connected = eoka::Browser::connect(owner.endpoint().unwrap())
        .proxy_credentials("fixture-user", "fixture-password")
        .cdp_timeout(Duration::from_secs(5))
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

/// A proxy that wants `user`'s login (the password is the same), refuses even
/// that once when `refuse_next` is set, and answers a POST with the size of its
/// body. Every login it is sent goes to `logins`.
async fn moody_proxy(
    user: &str,
    refuse_next: Arc<AtomicBool>,
    logins: Arc<Mutex<Vec<String>>>,
) -> HttpFixture {
    let expected = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{user}"));
    let expected = format!("Basic {expected}");
    HttpFixture::start(move |request| {
        let login = request.headers.get("proxy-authorization").cloned();
        let accepted = login.as_ref() == Some(&expected);
        // Chrome's own background requests must not use a refusal up.
        let refused = accepted
            && request.target.contains(".invalid/")
            && refuse_next.swap(false, Ordering::SeqCst);
        logins.lock().unwrap().extend(login);
        async move {
            if accepted && !refused {
                let path = request.target.rsplit('/').next().unwrap_or_default();
                let mut response = match path {
                    "upload" => Response::html(&request.body.len().to_string()),
                    "worker.js" => Response::html(&format!(
                        "onmessage = async () => postMessage(await {UPLOAD});"
                    )),
                    "frame" => Response::html(&format!(
                        "<script>{UPLOAD}.then((size) => parent.postMessage(size, '*'));</script>"
                    )),
                    "popup" => Response::html(&format!(
                        "<script>{UPLOAD}.then((size) => {{ opener.popupSize = size; }});</script>"
                    )),
                    _ => Response::html(
                        "<title>through</title><button onclick=\"window.open('popup')\">popup</button>",
                    ),
                };
                if path == "worker.js" {
                    response.headers = vec![("Content-Type".into(), "text/javascript".into())];
                }
                return response;
            }
            let mut response = Response::html("authenticate");
            response.status = "407 Proxy Authentication Required";
            response
                .headers
                .push(("Proxy-Authenticate".into(), "Basic realm=\"moody\"".into()));
            response
        }
    })
    .await
}

/// Upload 1 MiB of binary data. Chrome's event about it is about 2.5 MB.
/// A failure is an answer too: nobody hears a worker's, frame's or popup's
/// rejected promise, and the page would wait for its size in vain.
const UPLOAD: &str = "fetch('upload', { method: 'POST', body: new Blob([\
    Uint8Array.from({ length: 1 << 20 }, (_, index) => index * 73 + 19)]) })\
    .then((response) => response.text()).catch(String)";

/// Chrome forgets the login of a proxy that refuses it, and then asks again
/// for every request. With nobody to answer, the request would hang.
#[tokio::test]
#[ignore = "requires Chrome; local proxies only"]
async fn uploads_survive_a_proxy_that_asks_for_its_login_again() {
    let refusals: [Arc<AtomicBool>; 2] = Default::default();
    let logins: [Arc<Mutex<Vec<String>>>; 2] = Default::default();
    let users = ["first", "second"];
    let mut proxies = Vec::new();
    for ((user, refusals), logins) in users.iter().zip(&refusals).zip(&logins) {
        proxies.push(moody_proxy(user, Arc::clone(refusals), Arc::clone(logins)).await);
    }
    let proxy = |index: usize| {
        eoka::Proxy::new(proxies[index].url.trim_end_matches('/'))
            .with_credentials(users[index], users[index])
    };
    // One login is the browser's, the other a context's.
    let browser = support::launch(|c| c.proxy = Some(proxy(0))).await;
    let context = browser
        .new_context()
        .proxy(proxy(1))
        .lookup_geo(false)
        .await
        .unwrap();
    let pages = [
        browser.new_page("http://first.invalid/").await.unwrap(),
        context.new_page("http://second.invalid/").await.unwrap(),
    ];
    let uploads = [
        ("page", UPLOAD.to_owned()),
        (
            "worker",
            "new Promise((resolve) => { const worker = new Worker('worker.js');\
             worker.onmessage = (event) => resolve(event.data); worker.postMessage(0); })"
                .into(),
        ),
        (
            "cross-site iframe",
            "new Promise((resolve) => { onmessage = (event) => resolve(event.data);\
             const frame = document.createElement('iframe');\
             frame.src = 'http://frames.invalid/frame'; document.body.append(frame); })"
                .into(),
        ),
        (
            "popup",
            "new Promise((resolve) => { const check = () =>\
             window.popupSize ? resolve(popupSize) : setTimeout(check, 20); check(); })"
                .into(),
        ),
    ];
    for (place, script) in &uploads {
        for (page, refusals) in pages.iter().zip(&refusals) {
            refusals.store(true, Ordering::SeqCst);
            if *place == "popup" {
                page.locator("button").click().await.unwrap();
            }
            let size: String = match page.eval(script).await {
                Ok(size) => size,
                // Whether a popup opened, and what it shows.
                Err(error) => panic!("{place}: {error}; tabs: {:?}", browser.tabs().await),
            };
            assert_eq!(size, "1048576", "{place}");
            assert!(!refusals.load(Ordering::SeqCst), "{place}: not refused");
        }
    }
    for (user, logins) in users.iter().zip(&logins) {
        let own = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{user}"));
        let logins = logins.lock().unwrap();
        assert!(!logins.is_empty());
        assert!(
            logins.iter().all(|login| *login == format!("Basic {own}")),
            "a login meant for another proxy: {logins:?}"
        );
    }
    browser.close().await.unwrap();
}

/// Regression: a proxy that no longer took the login got it 32 times for each
/// request, which can lock an account and takes 32 round trips.
#[tokio::test]
#[ignore = "requires Chrome; local proxy only"]
async fn a_refused_login_is_not_sent_over_and_over() {
    let logins = Arc::new(Mutex::new(0));
    let seen = Arc::clone(&logins);
    let proxy = HttpFixture::start(move |request| {
        if request.target.starts_with("eoka-fixture.invalid")
            && request.headers.contains_key("proxy-authorization")
        {
            *seen.lock().unwrap() += 1;
        }
        async move {
            let mut response = Response::html("authenticate");
            response.status = "407 Proxy Authentication Required";
            response
                .headers
                .push(("Proxy-Authenticate".into(), "Basic realm=\"proxy\"".into()));
            response
        }
    })
    .await;
    let server = proxy.url.trim_end_matches('/');
    let login = eoka::Proxy::new(server).with_credentials("user", "expired");
    let browser = support::launch(|c| c.proxy = Some(login)).await;
    let page = browser.new_blank_page().await.unwrap();
    let error = page
        .goto("https://eoka-fixture.invalid/")
        .await
        .unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::NavigationFailed, "{error}");
    assert_eq!(*logins.lock().unwrap(), 3);
    browser.close().await.unwrap();
}

/// Chrome's event about this upload is over the 256 MiB a message may have:
/// a zero byte takes six there, and one and a third again as base64.
#[cfg(unix)]
#[tokio::test]
#[ignore = "requires Chrome; local proxy only"]
async fn an_upload_too_large_for_one_message_keeps_the_browser() {
    let proxy = moody_proxy("large", Arc::default(), Arc::default()).await;
    let browser = support::launch(|c| {
        c.proxy = Some(
            eoka::Proxy::new(proxy.url.trim_end_matches('/')).with_credentials("large", "large"),
        );
        c.cdp_timeout = Duration::from_secs(120);
    })
    .await;
    let page = browser.new_page("http://large.invalid/").await.unwrap();
    page.eval::<serde_json::Value>(
        "fetch('upload', { method: 'POST', body: new Blob([new Uint8Array(36 << 20)]) })\
         .then((response) => response.text())\
         .then((size) => { document.title = size; }); null",
    )
    .await
    .unwrap();
    // On a slow machine Chrome builds the event for so long that the page
    // counts as busy. It must come back; a lost browser would not.
    tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            match page.title().await {
                Ok(title) if title == (36 << 20).to_string() => break,
                Ok(title) => assert_eq!(title, "through"),
                Err(error) => assert_eq!(error.code(), eoka::ErrorCode::Unresponsive, "{error}"),
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the upload must finish");
    browser.close().await.unwrap();
}
