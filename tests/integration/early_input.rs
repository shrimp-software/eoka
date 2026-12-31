//! The first input to a document while scripts that would handle it are still
//! on their way.

use std::time::{Duration, Instant};

use crate::support::{self, HttpFixture, Response};
use eoka::{Action, ActionCall, Browser, Expectation, Page};

/// The page's own code: logs a letter for each input that it handles.
const APP: &str = "const log=document.getElementById('log');
document.getElementById('b').addEventListener('click',()=>{log.textContent+='c'});
document.getElementById('f').addEventListener('input',e=>{log.textContent=e.target.value});
addEventListener('keydown',e=>{if(e.key==='k')log.textContent+='k'});";

/// How late the scripts named `slow` are: long enough for input that does not
/// wait to be over.
const LATE: Duration = Duration::from_millis(1200);

/// Serves the page `?HTML` names, `slow` scripts late, `never` ones not at all.
/// `chunk.js` imports a `slow` one.
async fn fixture() -> HttpFixture {
    HttpFixture::start(|request| async move {
        let path = request.target;
        if path.contains("never") {
            std::future::pending::<()>().await;
        }
        if path.contains("slow") {
            tokio::time::sleep(LATE).await;
        }
        let script = |body: &str| Response {
            headers: vec![
                ("Content-Type".into(), "text/javascript".into()),
                ("Access-Control-Allow-Origin".into(), "*".into()),
            ],
            ..Response::html(body)
        };
        if path.starts_with("/chunk.js") {
            return script("import '/slow.js'");
        }
        if path.contains(".js") {
            return script(APP);
        }
        let head = PAGES
            .iter()
            .find(|(name, _)| path == format!("/{name}"))
            .map_or("", |(_, head)| head);
        let port = request.headers["host"].rsplit(':').next().unwrap();
        Response::html(&format!(
            "<!doctype html><title>t</title>{}<button id=b>Go</button><input id=f><p id=log></p>",
            head.replace("PORT", port)
        ))
    })
    .await
}

/// Pages by path: what each loads before its button and field.
const PAGES: [(&str, &str); 12] = [
    ("defer", "<script defer src=/slow.js></script>"),
    ("module", "<script type=module src=/slow.js></script>"),
    ("async", "<script async src=/slow.js></script>"),
    ("async-module", "<script async type=module src=/chunk.js></script>"),
    (
        "preloaded",
        "<link rel=modulepreload href=/slow.js><script>addEventListener('load',()=>import('/slow.js'))</script>",
    ),
    (
        "cdn",
        "<link rel=stylesheet href='http://cdn.test:PORT/s.css'><script async src='http://cdn.test:PORT/slow.js'></script>",
    ),
    (
        "moving",
        "<script defer src=/never.js></script><script>setTimeout(()=>{location='/defer'},600)</script>",
    ),
    (
        "ad",
        "<script async src='http://ads.test:PORT/never.js'></script><script defer src=/app.js></script>",
    ),
    (
        "inert",
        "<link rel=modulepreload media=print href=/never3.js><script async type=text/plain src=/never.js></script><script async nomodule src=/never2.js></script><script defer src=/app.js></script>",
    ),
    (
        "image",
        "<img src=/never.png><script async type=module src=/app.js></script>",
    ),
    (
        "hung",
        "<script async src=/never.js></script><script defer src=/app.js></script>",
    ),
    ("ready", "<script defer src=/app.js></script>"),
];

async fn plain() -> Browser {
    support::launch(|c| {
        c.mode = eoka::Mode::Plain;
        c.launch.extra_args.extend([
            "--host-resolver-rules=MAP *.test 127.0.0.1".into(),
            "--no-proxy-server".into(),
            "--site-per-process".into(),
        ]);
    })
    .await
}

fn click(page: &Page) -> ActionCall {
    page.locator("#b").click()
}

/// Opens `path` and runs `act` at once; the page's code must log `log`.
async fn lands(browser: &Browser, url: &str, act: impl Fn(&Page) -> ActionCall, log: &str) {
    let page = browser.new_blank_page().await.unwrap();
    page.goto(url).await.unwrap();
    act(&page)
        .await
        .unwrap_or_else(|error| panic!("{url}: {error}"));
    page.wait_until(Expectation::text("#log", log))
        .await
        .unwrap_or_else(|error| panic!("{url}: {error}"));
    browser.close_tab(page.target_id()).await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn the_first_input_waits_for_the_scripts_that_handle_it() {
    let (browser, server) = (plain().await, fixture().await);
    let at = |path: &str| format!("http://app.test:{}/{path}", server.port());
    for path in [
        "defer",
        "module",
        "async",
        "async-module",
        "preloaded",
        "cdn",
    ] {
        lands(&browser, &at(path), click, "c").await;
    }
    let fill = |page: &Page| page.locator("#f").fill("Ava");
    let press = |page: &Page| page.act(Action::press_key("k"));
    lands(&browser, &at("defer"), fill, "Ava").await;
    lands(&browser, &at("async"), press, "k").await;
    // The first document goes away with its script still unanswered.
    lands(&browser, &at("moving"), click, "c").await;
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn input_at_a_persons_pace_waits_for_scripts_too() {
    let (browser, server) = (support::browser().await, fixture().await);
    let url = format!("{}defer", server.url);
    lands(&browser, &url, click, "c").await;
    lands(&browser, &url, |page| page.locator("#f").fill("Ava"), "Ava").await;
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn input_into_an_iframe_waits_for_the_scripts_of_that_frame() {
    let (browser, server) = (plain().await, fixture().await);
    let top = format!("http://app.test:{}/ready", server.port());
    for host in ["app.test", "other.test"] {
        let page = browser.new_blank_page().await.unwrap();
        page.goto(top.as_str()).await.unwrap();
        let frame = format!("http://{host}:{}/defer", server.port());
        page.eval::<bool>(&format!(
            "document.body.innerHTML='<iframe src=\"{frame}\"></iframe>';true"
        ))
        .await
        .unwrap();
        click(&page).await.unwrap();
        page.wait_until(Expectation::text("#log", "c"))
            .await
            .unwrap_or_else(|error| panic!("{host}: {error}"));
    }
    browser.close().await.unwrap();
}

/// The longest that one document holds up input, as `first_input.js` has it.
const LIMIT: Duration = Duration::from_secs(5);

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_script_that_never_answers_delays_only_the_first_input() {
    let (browser, server) = (plain().await, fixture().await);
    let at = |path: &str| format!("http://app.test:{}/{path}", server.port());

    // Scripts that cannot matter: another site's, and ones Chrome never loads.
    // A hanging image does not hide that a module has run.
    for path in ["ad", "inert", "image"] {
        let page = browser.new_blank_page().await.unwrap();
        page.goto(at(path)).await.unwrap();
        let start = Instant::now();
        click(&page).await.unwrap();
        assert!(start.elapsed() < LIMIT, "{path}: {:?}", start.elapsed());
        page.wait_until(Expectation::text("#log", "c"))
            .await
            .unwrap();
    }

    // One of the page's own: waited for once, and not by reads.
    let page = browser.new_blank_page().await.unwrap();
    page.goto(at("hung")).await.unwrap();
    let start = Instant::now();
    assert_eq!(page.locator("#b").count().await.unwrap(), 1);
    assert!(start.elapsed() < LIMIT);
    let start = Instant::now();
    click(&page).await.unwrap();
    assert!(start.elapsed() >= LIMIT, "{:?}", start.elapsed());
    let start = Instant::now();
    click(&page).await.unwrap();
    assert!(start.elapsed() < LIMIT, "{:?}", start.elapsed());
    page.wait_until(Expectation::text("#log", "cc"))
        .await
        .unwrap();

    // An action with little time is sent within it.
    let page = browser.new_blank_page().await.unwrap();
    page.goto(at("hung")).await.unwrap();
    let act = click(&page).timeout(Duration::from_secs(4));
    act.await.unwrap();
    page.wait_until(Expectation::text("#log", "c"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}
