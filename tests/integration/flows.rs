//! What happens between actions: history, new tabs and downloads.

use crate::support;
use eoka::{
    Action, ClickCount, Destination, DownloadEvent, ErrorCode, Expectation, LocatorSpec, Pace, Page,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

async fn who(page: &Page) -> String {
    let who = page.locator("#who").element().await.unwrap();
    who.text().await.unwrap()
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_download_watch_that_stops_leaves_the_others_their_events() {
    let fixture = support::HttpFixture::start(|request| async move {
        let mut response = support::Response::html("<a id=file href=/file>File</a>");
        if request.target == "/file" {
            response.headers = vec![
                ("Content-Type".into(), "application/octet-stream".into()),
                ("Content-Disposition".into(), "attachment".into()),
            ];
        }
        response
    })
    .await;
    let browser = support::browser().await;
    let staging = support::Directory::new();
    let first = browser.new_context().await.unwrap();
    let second = browser.new_context().await.unwrap();
    let stopped = first.watch_downloads(&staging.0).await.unwrap();
    let dropped = browser.watch_downloads(&staging.0).await.unwrap();
    let mut watch = second.watch_downloads(&staging.0).await.unwrap();
    let page = second.new_page(&fixture.url).await.unwrap();
    stopped.stop().await.unwrap();
    drop(dropped);
    // The drop is done once the browser takes another watch.
    let again = async {
        loop {
            match browser.watch_downloads(&staging.0).await {
                Ok(again) => return again.stop().await,
                Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), again)
        .await
        .unwrap()
        .unwrap();
    page.locator("#file").click().await.unwrap();
    let event = watch
        .next_event_timeout(Duration::from_secs(10))
        .await
        .unwrap();
    assert!(matches!(event, Some(DownloadEvent::Beginning(_))));
    watch.stop().await.unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn back_and_forward_through_what_an_iframe_visited() {
    let fixture = support::HttpFixture::start(|request| async move {
        support::Response::html(match request.target.as_str() {
            "/outer" => "<p id=who>outer</p><iframe src=/one></iframe>",
            "/one" => "<a id=next href=/two>Next</a>",
            "/two" => "<p id=two>two</p>",
            _ => "<p id=who>start</p>",
        })
    })
    .await;
    for other_site in [false, true] {
        let browser = support::browser().await;
        let page = browser.new_page(&fixture.url).await.unwrap();
        let mut outer = format!("{}outer", fixture.url);
        if other_site {
            outer = outer.replace("127.0.0.1", "localhost");
        }
        page.goto(&outer).await.unwrap();
        page.locator("#next")
            .click()
            .expect(Expectation::visible("#two"))
            .await
            .unwrap();
        let quick = Duration::from_secs(10);
        // The iframe goes back, the page stays.
        page.act(Action::back()).timeout(quick).await.unwrap();
        page.wait_until(Expectation::visible("#next"))
            .await
            .unwrap();
        assert_eq!(who(&page).await, "outer");
        page.act(Action::forward()).timeout(quick).await.unwrap();
        page.wait_until(Expectation::visible("#two")).await.unwrap();
        page.act(Action::back()).timeout(quick).await.unwrap();
        page.act(Action::back()).timeout(quick).await.unwrap();
        assert_eq!(who(&page).await, "start");
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn reload_and_back_fail_on_a_page_that_does_not_load() {
    let down = Arc::new(AtomicBool::new(false));
    let is_down = Arc::clone(&down);
    // An empty reply with an error status makes Chrome show its own page.
    let fixture = support::HttpFixture::start(move |request| {
        let down = is_down.load(Ordering::SeqCst) && request.target == "/";
        async move {
            let mut response = support::Response::html("<p id=who>up</p>");
            if down {
                response.status = "503 Service Unavailable";
                response.body.clear();
            }
            response
                .headers
                .push(("Cache-Control".into(), "no-store".into()));
            response
        }
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    down.store(true, Ordering::SeqCst);
    let error = page.act(Action::reload()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::NavigationFailed, "{error}");
    down.store(false, Ordering::SeqCst);
    page.act(Action::reload()).await.unwrap();
    assert_eq!(who(&page).await, "up");
    page.goto(format!("{}other", fixture.url)).await.unwrap();
    down.store(true, Ordering::SeqCst);
    let error = page.act(Action::back()).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::NavigationFailed, "{error}");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_new_tab_does_not_decide_whether_the_network_is_idle() {
    let fixture =
        support::HttpFixture::html("<a id=open target=_blank href=/report>Report</a>").await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let idle = Expectation::network_idle(Duration::from_millis(200));
    let receipt = page
        .locator("#open")
        .click()
        .expect(idle.clone())
        .await
        .unwrap();
    assert_eq!(
        receipt.destination_target_id.as_ref(),
        Some(page.target_id())
    );
    let tabs = browser.tabs().await.unwrap().len();
    // Its first requests went unseen: refused before the click, not after.
    let error = page
        .locator("#open")
        .click()
        .destination(Destination::NewTab)
        .expect(Expectation::all([Expectation::DocumentReady, idle]))
        .await
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidExpectation, "{error}");
    assert_eq!(browser.tabs().await.unwrap().len(), tabs);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_new_tab_counts_once_it_shows_something() {
    let fixture = support::HttpFixture::start(|request| async move {
        support::Response::html(match request.target.as_str() {
            "/report" => "<p id=who>report</p>",
            _ => "<button id=later onclick=\"const w = window.open('about:blank'); setTimeout(() => w.location = new window.URL('/report', location), 500)\">Later</button>
                <button id=write onclick=\"const d = window.open('').document; d.write('<p id=who>receipt</p>'); d.close()\">Write</button>",
        })
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    for (button, shown) in [("#later", "report"), ("#write", "receipt")] {
        for expectation in [Expectation::DocumentReady, Expectation::hidden("#spinner")] {
            let click = Action::Click {
                target: LocatorSpec::from(button),
                pace: Some(Pace::Native),
                count: ClickCount::Single,
            };
            let receipt = page
                .act(click)
                .destination(Destination::NewTab)
                .expect(expectation)
                .timeout(Duration::from_secs(10))
                .await
                .unwrap();
            let id = receipt.destination_target_id.unwrap();
            let opened = browser.attach_page(&id).await.unwrap();
            assert_eq!(who(&opened).await, shown);
        }
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn conditions_together_hold_in_one_document() {
    let fixture = support::HttpFixture::start(|request| async move {
        let body = if request.target == "/new" {
            "<p id=who>new</p><script src=/slow></script><p id=end>end</p>"
        } else {
            "<p id=who>old</p>"
        };
        if request.target == "/slow" {
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        support::Response::html(body)
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    // The old document is ready. The URL is then told once the new one, which
    // is not, has committed.
    for delay in 0..60 {
        page.goto(&fixture.url).await.unwrap();
        page.eval(&format!(
            "setTimeout(() => location.href = '/new', {delay})"
        ))
        .discard()
        .await
        .unwrap();
        page.wait_until(Expectation::All {
            conditions: vec![
                Expectation::DocumentReady,
                Expectation::url_contains("/new"),
            ],
        })
        .await
        .unwrap();
        assert!(page.locator("#end").exists().await.unwrap());
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_read_during_a_navigation_never_reports_a_lost_context() {
    let fixture = support::HttpFixture::start(|_| async {
        support::Response::html(
            "<p id=who>here</p><script>setTimeout(() => location.reload(), 15)</script>",
        )
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let mut read = 0;
    for _ in 0..200 {
        let text = async { page.locator("#who").element().await?.text().await };
        match text.await {
            Ok(text) => {
                assert_eq!(text, "here");
                read += 1;
            }
            Err(error) => assert!(
                matches!(
                    error.code(),
                    ErrorCode::TargetStale | ErrorCode::ElementNotFound
                ),
                "{error}"
            ),
        }
    }
    assert!(read > 0);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn new_page_keeps_the_history_a_page_adds_while_it_loads() {
    let fixture = support::HttpFixture::start(|_| async {
        support::Response::html(
            "<p id=who></p><script>\
             const show = () => who.textContent = location.pathname; onpopstate = show;\
             if (location.pathname == '/list') history.pushState(0, '', '/list/first'); show()\
             </script>",
        )
    })
    .await;
    let browser = support::browser().await;
    let url = |path: &str| format!("{}{path}", fixture.url);
    let page = browser.new_page(&url("list")).await.unwrap();
    assert_eq!(who(&page).await, "/list/first");
    page.act(Action::back()).await.unwrap();
    assert_eq!(who(&page).await, "/list");
    // A page that adds nothing looks like one opened from a link.
    let page = browser.new_page(&url("plain")).await.unwrap();
    assert_eq!(page.eval::<u32>("history.length").await.unwrap(), 1);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn back_to_an_iframe_that_goes_on_by_itself_ends() {
    let fixture = support::HttpFixture::start(|request| async move {
        support::Response::html(match request.target.as_str() {
            "/one" => "<script>onload = () => setTimeout(() => location = '/two', 20)</script>",
            "/two" => "<p id=two>two</p>",
            _ => "<p id=who>outer</p><iframe src=/one></iframe>",
        })
    })
    .await;
    let browser = support::browser().await;
    // Not `new_page`, which may drop the entry of an iframe that is this quick.
    let page = browser.new_blank_page().await.unwrap();
    page.goto(&fixture.url).await.unwrap();
    let there = Expectation::visible("#two");
    page.wait_until(there.clone()).await.unwrap();
    // The iframe goes back, and on again before eoka looks.
    let quick = Duration::from_secs(10);
    page.act(Action::back()).timeout(quick).await.unwrap();
    page.wait_until(there).await.unwrap();
    assert_eq!(who(&page).await, "outer");
    browser.close().await.unwrap();
}
