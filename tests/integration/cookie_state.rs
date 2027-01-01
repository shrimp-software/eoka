//! Browser-level cookie capture, restore and scoped export.

use crate::support;
use std::time::Duration;

use eoka::{BrowserSession, Page, SessionCookie};
use serde_json::{json, Value};

const PAGE: &str = "<!doctype html><title>t</title>";

fn sorted_names(cookies: Vec<SessionCookie>) -> Vec<String> {
    let mut names: Vec<_> = cookies.into_iter().map(|c| c.name).collect();
    names.sort();
    names
}

/// Cookie names for the page's URL.
async fn names(page: &Page) -> Vec<String> {
    sorted_names(page.cookies().await.unwrap())
}

/// Cookie names in the page's whole browser context.
async fn jar(page: &Page) -> Vec<String> {
    sorted_names(page.all_cookies().await.unwrap())
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn capture_and_restore_keep_other_sites_cookies() {
    let server = support::HttpFixture::html(PAGE).await;
    let port = server.port();
    let browser = support::browser().await;
    let sso = browser
        .new_page(&format!("http://localhost:{port}/"))
        .await
        .unwrap();
    sso.set_cookies([eoka::SessionCookie::new("sso", "keep-me", "")])
        .await
        .unwrap();
    let app = browser
        .new_page(&format!("http://127.0.0.1:{port}/"))
        .await
        .unwrap();
    app.set_cookies([eoka::SessionCookie::new("app", "1", "")])
        .await
        .unwrap();

    assert_eq!(names(&app).await, ["app"]);
    let all = app.all_cookies().await.unwrap();
    assert_eq!(all.len(), 2);

    let state = app.capture_state().await.unwrap();
    assert_eq!(state.cookies.len(), 2);

    app.set_cookies([eoka::SessionCookie::new("added_later", "1", "")])
        .await
        .unwrap();
    app.restore_state(&state).await.unwrap();
    assert_eq!(names(&sso).await, ["sso"]);
    assert_eq!(names(&app).await, ["app"], "the restore replaces the jar");

    let after = app.all_cookies().await.unwrap();
    for original in &state.cookies {
        let restored = after
            .iter()
            .find(|c| c.name == original.name)
            .expect("restored cookie");
        assert_eq!(restored.domain, original.domain, "{}", original.name);
        assert_eq!(restored.value, original.value, "{}", original.name);
        assert_eq!(restored.path, original.path, "{}", original.name);
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn exported_header_matches_what_the_browser_sends() {
    let server = support::HttpFixture::start(|request| async move {
        support::Response::html(
            request
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("cookie"))
                .map_or("", |(_, value)| value),
        )
    })
    .await;
    let port = server.port();
    let url = format!("http://127.0.0.1:{port}/app/page");
    let browser = support::browser().await;
    let page = browser.new_page(&url).await.unwrap();
    page.eval(
        "document.cookie='enc=tok%3Dabc; path=/';\
         document.cookie='spaced=a b,c; path=/';\
         document.cookie='scoped=1; path=/app'",
    )
    .discard()
    .await
    .unwrap();
    // Chrome stores a `document.cookie` write in another process.
    page.eval(
        "new Promise(done => {\
           const check = () => document.cookie.split('; ').length === 3\
             ? done() : setTimeout(check, 10);\
           check();\
         })",
    )
    .discard()
    .await
    .unwrap();
    page.goto(&url).await.unwrap();
    page.wait_until(eoka::Expectation::visible("body"))
        .timeout(Duration::from_secs(2))
        .await
        .unwrap();
    let sent: String = page.eval("document.body.textContent").await.unwrap();

    let session = BrowserSession::new(
        page.all_cookies().await.unwrap(),
        String::new(),
        url.clone(),
    );
    let mut sent: Vec<&str> = sent.split("; ").collect();
    let header = session.cookie_header_for(&url).unwrap();
    let mut exported: Vec<&str> = header.split("; ").collect();
    sent.sort_unstable();
    exported.sort_unstable();
    assert_eq!(exported, sent);
    assert!(exported.contains(&"enc=tok%3Dabc"));
    assert_eq!(
        session
            .cookie_header_for(&format!("http://localhost:{port}/"))
            .unwrap(),
        ""
    );
    browser.close().await.unwrap();
}

fn cookie(name: &str, domain: &str) -> SessionCookie {
    SessionCookie::new(name, "1", domain)
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn all_cookies_reads_the_pages_own_browser_context() {
    let browser = support::browser().await;
    let default_page = browser.new_blank_page().await.unwrap();
    default_page
        .set_cookies(vec![cookie("default_context", "a.test")])
        .await
        .unwrap();

    let transport = default_page.session().transport();
    let context: Value = transport
        .send("Target.createBrowserContext", &json!({}))
        .await
        .unwrap();
    let target: Value = transport
        .send(
            "Target.createTarget",
            &json!({"url": "about:blank", "browserContextId": context["browserContextId"]}),
        )
        .await
        .unwrap();
    let other_page = browser
        .attach_page(&target["targetId"].as_str().unwrap().into())
        .await
        .unwrap();
    other_page
        .set_cookies(vec![cookie("other_context", "b.test")])
        .await
        .unwrap();

    assert_eq!(jar(&default_page).await, ["default_context"]);
    assert_eq!(jar(&other_page).await, ["other_context"]);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn restoring_into_a_live_session_deletes_nothing() {
    let server = support::HttpFixture::html(PAGE).await;
    let browser = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.set_cookies(vec![
        cookie("bank", "bank.test"),
        cookie("mail", "mail.test"),
    ])
    .await
    .unwrap();
    page.set_cookies([eoka::SessionCookie::new("app", "1", "")])
        .await
        .unwrap();

    let mut state = page.capture_state().await.unwrap();
    state.cookies.retain(|c| c.name == "app");
    page.restore_state(&state).await.unwrap();

    assert_eq!(jar(&page).await, ["app", "bank", "mail"]);
    browser.close().await.unwrap();
}

/// Requests seen by a fixture: path and Cookie header.
type Seen = std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>;

async fn recording_fixture(seen: Seen) -> support::HttpFixture {
    support::HttpFixture::start(move |request| {
        let seen = seen.clone();
        async move {
            let cookie = request.headers.get("cookie").cloned().unwrap_or_default();
            seen.lock().unwrap().push((request.target.clone(), cookie));
            if request.target.starts_with("/redirect") {
                let port = request.headers["host"]
                    .rsplit(':')
                    .next()
                    .unwrap()
                    .to_owned();
                return support::Response {
                    status: "302 Found",
                    headers: vec![(
                        "Location".into(),
                        format!("http://localhost:{port}/landing"),
                    )],
                    body: Vec::new(),
                    body_gate: None,
                };
            }
            support::Response::html(PAGE)
        }
    })
    .await
}

fn state_for(url: &str, cookies: Vec<SessionCookie>) -> eoka::BrowserState {
    let mut state = eoka::BrowserState::default();
    state.cookies = cookies;
    state.url = String::from(url);
    state
}

/// Regression: on a page with an opaque origin (`about:blank`, `data:`),
/// reading storage threw `SecurityError`, so the whole capture failed.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn capture_on_an_opaque_origin_has_empty_storage() {
    let browser = support::browser().await;
    let page = browser
        .new_page("data:text/html,<title>t</title>")
        .await
        .unwrap();
    let state = page.capture_state().await.unwrap();
    assert!(state.local_storage.is_empty());
    assert!(state.session_storage.is_empty());
    browser.close().await.unwrap();
}

const CLIENT_HINTS: &str = "(async () => { const d = await navigator.userAgentData.getHighEntropyValues(['platformVersion', 'architecture', 'fullVersionList']); return JSON.stringify([navigator.userAgent, navigator.userAgentData.platform, d.platformVersion, d.architecture, d.fullVersionList]); })()";

/// Regression: restoring the same user agent sent a bare
/// `Emulation.setUserAgentOverride`, which dropped the fingerprint's
/// platform and client-hint metadata.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn restore_keeps_the_fingerprints_client_hints() {
    let server = support::HttpFixture::html(PAGE).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let before: String = page.eval(CLIENT_HINTS).await.unwrap();
    let state = page.capture_state().await.unwrap();
    page.restore_state(&state).await.unwrap();
    let after: String = page.eval(CLIENT_HINTS).await.unwrap();
    assert_eq!(after, before);
    browser.close().await.unwrap();
}

/// A different saved user agent gets a full override derived from it, so
/// client hints agree with the restored user agent.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn restore_of_another_user_agent_sets_matching_client_hints() {
    let server = support::HttpFixture::html(PAGE).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let mut state = page.capture_state().await.unwrap();
    let original = state.user_agent.clone();
    let version = original
        .split("Chrome/")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap();
    let major = version.split('.').next().unwrap();
    let other_version = format!("{}.0.1.2", major.parse::<u32>().unwrap() - 1);
    state.user_agent = original.replace(version, &other_version);
    page.restore_state(&state).await.unwrap();
    let hints: Value =
        serde_json::from_str(&page.eval::<String>(CLIENT_HINTS).await.unwrap()).unwrap();
    assert_eq!(hints[0], state.user_agent.as_str());
    assert!(hints[1].as_str().is_some_and(|p| !p.is_empty()), "{hints}");
    assert!(
        hints[4].to_string().contains(&other_version),
        "full version list follows the restored user agent: {hints}"
    );
    browser.close().await.unwrap();
}

/// Regression: restore navigated to the saved URL before replacing cookies,
/// so the first request carried the old jar.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn restore_sets_cookies_before_loading_the_saved_url() {
    let seen = Seen::default();
    let server = recording_fixture(seen.clone()).await;
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let url = format!("{}account", server.url);
    let mut auth = cookie("auth", "127.0.0.1");
    auth.value = "restored".into();
    page.restore_state(&state_for(&url, vec![auth]))
        .await
        .unwrap();
    let seen = seen.lock().unwrap().clone();
    let loads: Vec<_> = seen.iter().filter(|(path, _)| path == "/account").collect();
    assert!(!loads.is_empty());
    for (_, cookie) in loads {
        assert_eq!(cookie, "auth=restored");
    }
    browser.close().await.unwrap();
}

/// Regression: storage was written to whatever origin the saved URL
/// redirected to.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn restore_refuses_to_write_storage_to_another_origin() {
    let server = recording_fixture(Seen::default()).await;
    let port = server.port();
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let mut state = state_for(&format!("http://127.0.0.1:{port}/redirect"), vec![]);
    state.local_storage.insert("token".into(), "secret".into());
    let error = page.restore_state(&state).await.unwrap_err();
    assert!(error.to_string().contains("storage"), "{error}");
    assert!(page.url().await.unwrap().starts_with("http://localhost:"));
    let leaked: Option<String> = page.eval("localStorage.getItem('token')").await.unwrap();
    assert_eq!(leaked, None);

    // Nothing to write: a redirect is not an error.
    state.local_storage.clear();
    page.restore_state(&state).await.unwrap();
    browser.close().await.unwrap();
}

/// Regression: live sessions documented a merge but cleared origin storage.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn restoring_into_a_live_session_keeps_other_storage() {
    let server = support::HttpFixture::html(PAGE).await;
    let browser = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.eval("localStorage.setItem('theirs', '1'); sessionStorage.setItem('tab', '1')")
        .discard()
        .await
        .unwrap();
    let mut state = page.capture_state().await.unwrap();
    state.local_storage.clear();
    state.session_storage.clear();
    state.local_storage.insert("ours".into(), "2".into());
    page.restore_state(&state).await.unwrap();
    let kept: Vec<Option<String>> = page
        .eval("[localStorage.getItem('theirs'), localStorage.getItem('ours'), sessionStorage.getItem('tab')]")
        .await
        .unwrap();
    assert_eq!(kept, [Some("1".into()), Some("2".into()), Some("1".into())]);
    browser.close().await.unwrap();
}

/// A non-live restore replaces the saved origin's storage.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn restore_replaces_storage_of_the_saved_origin() {
    let server = support::HttpFixture::html(PAGE).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.eval("localStorage.setItem('token', 'old'); localStorage.setItem('stale', '1')")
        .discard()
        .await
        .unwrap();
    let mut state = page.capture_state().await.unwrap();
    state.local_storage.remove("stale");
    state.local_storage.insert("token".into(), "new".into());
    // Larger than the 1 MiB function-argument limit.
    state
        .local_storage
        .insert("big".into(), "x".repeat(3 * 1024 * 1024));
    page.restore_state(&state).await.unwrap();
    let stored: Vec<Option<String>> = page
        .eval("[localStorage.getItem('token'), localStorage.getItem('stale'), String(localStorage.getItem('big')?.length)]")
        .await
        .unwrap();
    assert_eq!(
        stored,
        [
            Some("new".into()),
            None,
            Some((3 * 1024 * 1024).to_string())
        ]
    );
    browser.close().await.unwrap();
}

/// Regression: the restore loaded the saved URL with empty storage first, and
/// wrote only then. A page that keeps its state in memory wrote the empty one
/// back when it was reloaded, and one with a hash in its URL was not reloaded.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn restored_storage_is_there_before_the_pages_scripts_run() {
    let server = support::HttpFixture::html(
        "<script>window.found = localStorage.getItem('token');\
         addEventListener('pagehide', () => localStorage.setItem('token', String(found)));</script>",
    )
    .await;
    for mode in [eoka::Mode::default(), eoka::Mode::Plain] {
        let browser = support::launch(|c| c.mode = mode).await;
        let cases = [
            ("", ""),
            ("#/inbox", ""),
            ("#/inbox", "goto"),
            ("#/inbox", "link"),
        ];
        for (hash, visited) in cases {
            let url = format!("{}{hash}", server.url);
            let context = browser.new_context().await.unwrap();
            let page = context.new_blank_page().await.unwrap();
            if visited == "goto" {
                page.goto(&url).await.unwrap();
            }
            if visited == "link" {
                page.goto(format!("{}?start", server.url)).await.unwrap();
                let follow = format!("location.href = {url:?}");
                page.eval(&follow).discard().await.unwrap();
                page.wait_until(eoka::Expectation::url_contains("#/inbox"))
                    .await
                    .unwrap();
                let from: String = page.eval("document.referrer").await.unwrap();
                assert!(from.contains("start"), "{from:?}");
            }
            let mut state = state_for(&url, vec![]);
            state.local_storage.insert("token".into(), "saved".into());
            state.session_storage.insert("tab".into(), "1".into());
            page.restore_state(&state).await.unwrap();
            let read =
                "[window.found, localStorage.getItem('token'), sessionStorage.getItem('tab')]";
            let found: Vec<Option<String>> = page.eval(read).await.unwrap();
            let saved = ["saved", "saved", "1"].map(|value| Some(value.to_owned()));
            assert_eq!(found, saved, "{hash:?}, visited: {visited}");

            // The restore leaves nothing behind that writes storage again.
            page.eval("window.found = 'later'").discard().await.unwrap();
            page.act(eoka::Action::reload()).await.unwrap();
            let found: Vec<Option<String>> = page.eval(read).await.unwrap();
            assert_eq!(found[0].as_deref(), Some("later"));
            context.close().await.unwrap();
        }
        browser.close().await.unwrap();
    }
}

/// Regression: Chrome shows the next page while the old one still runs its
/// `pagehide` handlers in another process. What a slow one stored there came
/// after the restore, and the restored login was gone.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_page_that_leaves_slowly_does_not_store_over_what_is_restored() {
    // The second page has names of its own where a script would look for Chrome's.
    let server = support::HttpFixture::html(
        "<script>window.found = localStorage.getItem('token');\
         if (found !== 'saved') addEventListener('pagehide', () => {\
         const end = Date.now() + 400; while (Date.now() < end);\
         localStorage.setItem('left', '1'); localStorage.setItem('token', 'old'); });\
         if (location.search) { window.origin = 'own'; window.URL = class {}; }</script>",
    )
    .await;
    for (mode, names) in [
        (eoka::Mode::default(), ""),
        (eoka::Mode::default(), "?own"),
        (eoka::Mode::Plain, "?own"),
    ] {
        let browser = support::launch(|c| c.mode = mode).await;
        let open = format!("{}{names}", server.url);
        let page = browser.new_page(&open).await.unwrap();
        let mut state = state_for(&server.url, vec![]);
        state.local_storage.insert("token".into(), "saved".into());
        page.restore_state(&state).await.unwrap();
        // Until well after the old page's handler would have stored its own.
        let token: String = page
            .eval(
                "new Promise(done => { addEventListener('storage', () => done('overwritten'));\
                 setTimeout(() => done(localStorage.getItem('token')), 1000); })",
            )
            .await
            .unwrap();
        assert_eq!(token, "saved");
        browser.close().await.unwrap();
    }
}

/// A page that asks whether to leave is told of at once, with its question open.
/// The restore waited 2 s for it to leave and then 10 s for an answer.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_restore_into_a_page_that_asks_before_leaving_says_so() {
    let server =
        support::HttpFixture::html("<input oninput='onbeforeunload = e => e.preventDefault()'>")
            .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.locator("input").fill("abc").await.unwrap();
    let mut state = state_for(&server.url, vec![]);
    state.local_storage.insert("token".into(), "saved".into());
    let error = page.restore_state(&state).await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::DialogOpen, "{error}");
    let message = error.to_string();
    assert!(message.contains("The action opened"), "{message}");
    page.handle_dialog(eoka::DialogResponse::Accept)
        .await
        .unwrap();
    page.wait_until(eoka::Expectation::url("about:blank"))
        .await
        .unwrap();
    page.restore_state(&state).await.unwrap();
    let token: String = page.eval("localStorage.getItem('token')").await.unwrap();
    assert_eq!(token, "saved");
    browser.close().await.unwrap();
}

/// An iframe of the saved site stored over the restored login as well when its
/// page, of another host of that site, was left.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn an_iframe_that_is_left_does_not_store_over_what_is_restored() {
    let server = support::HttpFixture::start(|request| async move {
        let host = &request.headers["host"];
        support::Response::html(&if host.starts_with("www.") {
            "<script>if (window !== top) addEventListener('pagehide', () => {\
             const end = Date.now() + 400; while (Date.now() < end);\
             localStorage.setItem('token', 'old'); });</script>"
                .to_owned()
        } else {
            format!("<iframe src='http://www.{host}/'></iframe>")
        })
    })
    .await;
    let browser = support::launch(|c| {
        c.launch.extra_args.extend([
            "--host-resolver-rules=MAP *.test 127.0.0.1".into(),
            "--no-proxy-server".into(),
        ]);
    })
    .await;
    let port = server.port();
    let page = browser
        .new_page(&format!("http://app.test:{port}/"))
        .await
        .unwrap();
    let loaded = "new Promise(done => document.readyState === 'complete' ? done(true)\
                  : addEventListener('load', () => done(true)))";
    assert!(page.eval::<bool>(loaded).await.unwrap());
    let mut state = state_for(&format!("http://www.app.test:{port}/"), vec![]);
    state.local_storage.insert("token".into(), "saved".into());
    page.restore_state(&state).await.unwrap();
    let token: String = page
        .eval(
            "new Promise(done => { addEventListener('storage', () => done('overwritten'));\
             setTimeout(() => done(localStorage.getItem('token')), 1000); })",
        )
        .await
        .unwrap();
    assert_eq!(token, "saved");
    browser.close().await.unwrap();
}

/// Regression: storage was written again in every document until the restore had
/// ended. A page that renewed the saved login and sent itself on, or reloaded
/// once, lost what it had changed, and one that reloads until its note is in
/// storage never stopped.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_restore_writes_storage_only_once_when_the_page_goes_on() {
    let next = [
        "location.href = '?next'",
        "location.replace('?next')",
        "location.reload()",
    ];
    for go in next {
        let server = support::HttpFixture::start(move |_| async move {
            support::Response::html(&format!(
                "<meta name=referrer content=no-referrer><script>\
             if (!sessionStorage.getItem('noted')) {{\
             sessionStorage.setItem('noted', localStorage.getItem('token'));\
             localStorage.setItem('token', 'renewed'); {go}; }}</script>"
            ))
        })
        .await;
        let browser = support::browser().await;
        for hash in ["", "#/inbox"] {
            let context = browser.new_context().await.unwrap();
            let page = context.new_blank_page().await.unwrap();
            let mut state = state_for(&format!("{}{hash}", server.url), vec![]);
            state.local_storage.insert("token".into(), "saved".into());
            page.restore_state(&state).await.unwrap();
            let found: Vec<Option<String>> = page
                .eval("[localStorage.getItem('token'), sessionStorage.getItem('noted')]")
                .await
                .unwrap();
            let kept = ["renewed", "saved"].map(|value| Some(value.to_owned()));
            assert_eq!(found, kept, "{go} {hash}");
            context.close().await.unwrap();
        }
        browser.close().await.unwrap();
    }
}

/// Regression: a page of the site that changed its URL while it was left made
/// the restore take the saved URL's document for a later one: it reported
/// success and wrote no storage.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_restore_leaves_a_page_that_keeps_changing_its_url() {
    let server = support::HttpFixture::html("<p>page</p>").await;
    let browser = support::browser().await;
    for change in ["pushState", "replaceState"] {
        let context = browser.new_context().await.unwrap();
        let page = context.new_blank_page().await.unwrap();
        page.goto(format!("{}?open", server.url)).await.unwrap();
        // The last one comes as the page is left, whatever the speed.
        let busy = format!(
            "{{ const change = () => history.{change}(0, '', '?' + Math.random()); \
             setInterval(change, 1); addEventListener('visibilitychange', change); }}"
        );
        page.eval(&busy).discard().await.unwrap();
        let mut state = state_for(&server.url, vec![]);
        state.local_storage.insert("token".into(), "saved".into());
        page.restore_state(&state).await.unwrap();
        let found: Option<String> = page.eval("localStorage.getItem('token')").await.unwrap();
        assert_eq!(found.as_deref(), Some("saved"), "{change}");
        context.close().await.unwrap();
    }
    browser.close().await.unwrap();
}

/// Regression: a captured storage lacked the entries named like something a
/// `Storage` object has itself, and a restored one the entry `__proto__`.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn storage_keeps_entries_named_like_its_own_members() {
    let server = support::HttpFixture::html(PAGE).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let names = [
        "key",
        "length",
        "clear",
        "constructor",
        "__proto__",
        "plain",
    ];
    let write = format!(
        "for (const name of {}) localStorage.setItem(name, `my ${{name}}`)",
        json!(names)
    );
    page.eval(&write).discard().await.unwrap();
    let state = page.capture_state().await.unwrap();
    assert_eq!(state.local_storage.len(), names.len());

    let context = browser.new_context().await.unwrap();
    let page = context.new_blank_page().await.unwrap();
    page.restore_state(&state).await.unwrap();
    for name in names {
        let read = format!("localStorage.getItem('{name}')");
        let value: Option<String> = page.eval(&read).await.unwrap();
        assert_eq!(value, Some(format!("my {name}")));
    }
    browser.close().await.unwrap();
}

async fn resolver_browser() -> eoka::Browser {
    support::launch(|c| {
        c.launch
            .extra_args
            .push("--host-resolver-rules=MAP *.test 127.0.0.1".into());
    })
    .await
}

/// Checked rather than changed: Chrome keeps a dotless `domain` host-only, so
/// `set_cookies_bulk` does not widen host-only or `__Host-` cookies to
/// subdomains when it passes `domain`.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn bulk_import_keeps_host_only_cookies_host_only() {
    let server = support::HttpFixture::html(PAGE).await;
    let port = server.port();
    let browser = resolver_browser().await;
    let page = browser
        .new_page(&format!("http://app.site.test:{port}/"))
        .await
        .unwrap();
    page.eval(
        "document.cookie='host=1; path=/'; document.cookie='wide=1; domain=site.test; path=/'",
    )
    .discard()
    .await
    .unwrap();
    let mut host_prefixed = cookie("__Host-id", "app.site.test");
    host_prefixed.secure = true;
    // document.cookie reaches Chrome's cookie store asynchronously.
    let mut written = page.all_cookies().await.unwrap();
    for _ in 0..50 {
        if written.len() == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        written = page.all_cookies().await.unwrap();
    }
    let saved: Vec<_> = written.into_iter().chain([host_prefixed]).collect();
    page.clear_all_cookies().await.unwrap();
    page.set_cookies(saved.clone()).await.unwrap();

    let mut after = page.all_cookies().await.unwrap();
    after.sort_by(|a, b| a.name.cmp(&b.name));
    let domains: Vec<_> = after
        .iter()
        .map(|c| (c.name.as_str(), c.domain.as_str()))
        .collect();
    assert_eq!(
        domains,
        [
            ("__Host-id", "app.site.test"),
            ("host", "app.site.test"),
            ("wide", ".site.test")
        ]
    );
    page.goto(format!("http://sub.app.site.test:{port}/"))
        .await
        .unwrap();
    let seen: String = page.eval("document.cookie").await.unwrap();
    assert_eq!(seen, "wide=1");
    browser.close().await.unwrap();
}

/// Regression: capture dropped the CHIPS partition key, so a restore turned a
/// partitioned cookie into an unpartitioned one.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn partitioned_cookies_keep_their_partition() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let mut partitioned = cookie("chips", "embed.test");
    partitioned.secure = true;
    partitioned.same_site = Some("None".into());
    partitioned.partition_key = Some(eoka::CookiePartitionKey::new("https://top.test"));
    page.set_cookies(vec![partitioned.clone(), cookie("plain", "embed.test")])
        .await
        .unwrap();

    let saved = page.all_cookies().await.unwrap();
    let chips = saved.iter().find(|c| c.name == "chips").unwrap();
    assert_eq!(chips.partition_key, partitioned.partition_key);
    assert_eq!(
        saved
            .iter()
            .find(|c| c.name == "plain")
            .unwrap()
            .partition_key,
        None
    );

    page.clear_all_cookies().await.unwrap();
    page.set_cookies(saved).await.unwrap();
    let restored = page.all_cookies().await.unwrap();
    let chips = restored.iter().find(|c| c.name == "chips").unwrap();
    assert_eq!(chips.partition_key, partitioned.partition_key);
    browser.close().await.unwrap();
}

/// `Page::fetch` sends the page's cookies, stops at `max_bytes`, and omits
/// binary bodies.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn fetch_sends_cookies_and_bounds_the_body() {
    let server = support::HttpFixture::start(|request| async move {
        match request.target.as_str() {
            "/echo" => support::Response {
                status: "200 OK",
                headers: vec![("Content-Type".into(), "text/plain".into())],
                body: request
                    .headers
                    .get("cookie")
                    .cloned()
                    .unwrap_or_default()
                    .into_bytes(),
                body_gate: None,
            },
            "/image" => support::Response {
                status: "200 OK",
                headers: vec![("Content-Type".into(), "image/png".into())],
                body: vec![0x89, b'P', b'N', b'G'],
                body_gate: None,
            },
            _ => support::Response::html(PAGE),
        }
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.set_cookies([SessionCookie::new("sid", "abc123", "")])
        .await
        .unwrap();

    let echoed = page.fetch(&eoka::FetchRequest::get("/echo")).await.unwrap();
    assert_eq!(echoed.status, 200);
    assert_eq!(echoed.body, "sid=abc123");
    assert!(!echoed.truncated);

    let mut short = eoka::FetchRequest::get("/echo");
    short.max_bytes = 3;
    let short = page.fetch(&short).await.unwrap();
    assert_eq!(short.body, "sid");
    assert!(short.truncated);

    // A body exactly at the limit is whole, not truncated.
    let mut exact = eoka::FetchRequest::get("/echo");
    exact.max_bytes = "sid=abc123".len();
    let exact = page.fetch(&exact).await.unwrap();
    assert_eq!(exact.body, "sid=abc123");
    assert!(!exact.truncated);

    let image = page
        .fetch(&eoka::FetchRequest::get("/image"))
        .await
        .unwrap();
    assert_eq!(image.body_omitted.as_deref(), Some("binary"));
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn same_site_is_read_in_any_case_and_an_insecure_none_is_refused() {
    let server = support::HttpFixture::html(PAGE).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let mut lax = SessionCookie::new("lax", "1", "");
    lax.same_site = Some("lax".into());
    page.set_cookies([lax]).await.unwrap();
    let stored = page.cookies().await.unwrap();
    assert_eq!(stored[0].same_site.as_deref(), Some("Lax"));

    let mut none = SessionCookie::new("none", "1", "");
    none.same_site = Some("None".into());
    let error = page.set_cookies([none]).await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::InvalidArgument, "{error}");
    let mut odd = SessionCookie::new("odd", "1", "");
    odd.same_site = Some("no_restriction".into());
    let error = page.set_cookies([odd]).await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::InvalidArgument, "{error}");
    assert_eq!(names(&page).await, ["lax"]);
    browser.close().await.unwrap();
}
