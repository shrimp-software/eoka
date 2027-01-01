//! Elements inside cross-site iframes: which frames a read touches, and that
//! nothing is read or clicked in a frame other than the one named.

use std::sync::Arc;
use std::time::Duration;

use crate::support::{self, HttpFixture, Response};
use eoka::cdp::CdpEvent;
use eoka::{
    Browser, DispatchState, Element, ErrorCode, Expectation, Frame, FrameId, LocatorSpec, Page,
};
use serde_json::{json, Value};
use tokio::sync::Notify;

const FORM: &str = "<body style='margin:0'><p id=host></p><input id=name>\
    <button id=go onclick='n.textContent++'>Go</button><b id=n>0</b>\
    <script>host.textContent=location.hostname</script>";

/// `/` holds an iframe on each of `hosts`; every other page is [`FORM`], and
/// `/nest?a,b` one that holds an iframe on `a`, which holds one on `b`.
async fn fixture(hosts: &'static [&'static str]) -> HttpFixture {
    let mut fixture = HttpFixture::start(move |request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        let frame = |host: &str, path: &str| {
            format!("<iframe src='http://{host}:{port}/{path}' style='width:400px;height:120px;border:3px solid;padding:2px'></iframe>")
        };
        let nested = request.target.strip_prefix("/nest?");
        Response::html(&match (request.target.as_str(), nested) {
            ("/", _) => hosts.iter().map(|host| frame(host, "form")).collect(),
            (_, Some(rest)) => match rest.split_once(',') {
                Some((next, rest)) => frame(next, &format!("nest?{rest}")),
                None => frame(rest, "form"),
            },
            _ => FORM.to_owned(),
        })
    })
    .await;
    fixture.url = format!("http://a.test:{}/", fixture.port());
    fixture
}

/// The launched browser holds a session on every cross-site iframe; the plain
/// one looks them up.
async fn browsers() -> [Browser; 2] {
    let plain = support::launch(|c| {
        c.mode = eoka::Mode::Plain;
        c.launch.extra_args.extend([
            "--host-resolver-rules=MAP *.test 127.0.0.1".into(),
            "--no-proxy-server".into(),
            "--site-per-process".into(),
        ]);
    });
    [support::site_isolated_browser().await, plain.await]
}

/// The id of the frame showing `path` on `host`, once its script has run.
async fn frame(page: &Page, host: &str, path: &str) -> FrameId {
    let prefix = format!("http://{host}:");
    let wait = async {
        loop {
            let frames = page.frames().await.unwrap_or_default();
            let found = frames
                .iter()
                .find(|f| f.info.url.starts_with(&prefix) && f.info.url.ends_with(path));
            if let Some(found) = found {
                let id = found.info.id.clone();
                let shown = page
                    .eval::<String>("document.querySelector('#host')?.textContent ?? ''")
                    .frame(Frame::Id(id.clone()))
                    .await;
                if shown.is_ok_and(|shown| shown == host) {
                    return id;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), wait)
        .await
        .unwrap_or_else(|_| panic!("no frame on {host}"))
}

/// Waits until the pages around `frame` have given it a place. One that hangs
/// before then never does, and nothing in the frame is visible.
async fn laid_out(page: &Page, frame: &FrameId) {
    let wait = async {
        while !page
            .eval::<bool>("document.querySelector('#host').getClientRects().length > 0")
            .frame(Frame::Id(frame.clone()))
            .await
            .is_ok_and(|placed| placed)
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), wait)
        .await
        .expect("the frame was never laid out");
}

async fn element(page: &Page, frame: &FrameId, selector: &str) -> Element {
    page.locator(selector)
        .in_frame(frame.clone())
        .element()
        .await
        .unwrap()
}

async fn text(page: &Page, frame: &FrameId, selector: &str) -> eoka::Result<String> {
    page.locator(selector)
        .in_frame(frame.clone())
        .element()
        .await?
        .text()
        .await
}

/// Click the button in `frame` and check that `host`'s document counted it.
async fn click_counts(page: &Page, frame: &FrameId, host: &str) {
    assert_eq!(text(page, frame, "#host").await.unwrap(), host);
    let before: u32 = text(page, frame, "#n").await.unwrap().parse().unwrap();
    page.locator("#go")
        .in_frame(frame.clone())
        .click()
        .expect(Expectation::text(
            eoka::LocatorSpec::css("#n").in_frame(frame.clone()),
            (before + 1).to_string(),
        ))
        .await
        .unwrap();
}

/// Frame sessions Chrome attached since `events` was last drained.
fn attached(events: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<CdpEvent>>) -> usize {
    std::iter::from_fn(|| events.try_recv().ok())
        .filter(|event| {
            event.method == "Target.attachedToTarget"
                && event.params["targetInfo"]["type"] == "iframe"
        })
        .count()
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn reading_one_iframe_leaves_the_others_alone() {
    let fixture = fixture(&["b.test", "c.test", "d.test", "e.test", "f.test"]).await;
    // Stealth holds a session on every cross-site iframe; plain looks them up.
    for (launch, per_read) in support::site_isolated_modes().into_iter().zip([0, 1]) {
        let browser = launch.await.unwrap();
        let page = browser.new_page(&fixture.url).await.unwrap();
        let id = frame(&page, "d.test", "/form").await;
        let go = element(&page, &id, "#go").await;
        page.wait_until(Expectation::network_idle(Duration::from_millis(300)))
            .await
            .unwrap();
        let mut events = page.session().transport().subscribe();

        assert_eq!(go.text().await.unwrap(), "Go");
        assert_eq!(attached(&mut events), per_read);

        let shown = go.bounding_box().await.unwrap().unwrap();
        assert_eq!(attached(&mut events), per_read);
        let inner: [f64; 4] = page
            .eval("(() => { const r = go.getBoundingClientRect(), s = getComputedStyle(go), n = parseFloat; return [r.x + n(s.borderLeftWidth) + n(s.paddingLeft), r.y + n(s.borderTopWidth) + n(s.paddingTop), n(s.width), n(s.height)] })()")
            .frame(Frame::Id(id.clone()))
            .await
            .unwrap();
        let owner: [f64; 2] = page
            .eval("(() => { const r = document.querySelectorAll('iframe')[2].getBoundingClientRect(); return [r.x + 5, r.y + 5] })()")
            .await
            .unwrap();
        assert!((shown.x - owner[0] - inner[0]).abs() < 1.0, "{shown:?}");
        assert!((shown.y - owner[1] - inner[1]).abs() < 1.0, "{shown:?}");
        attached(&mut events);

        click_counts(&page, &id, "d.test").await;
        let name = page.locator("#name").in_frame(id.clone());
        name.fill("Ada").await.unwrap();
        if per_read == 0 {
            assert_eq!(attached(&mut events), 0);
        }
        assert_eq!(
            element(&page, &id, "#name").await.value().await.unwrap(),
            "Ada"
        );
        browser.close().await.unwrap();
    }
}

/// Point the page's first iframe at `host` and wait until it shows it.
async fn show(page: &Page, fixture: &HttpFixture, host: &str) -> FrameId {
    let url = format!("http://{host}:{}/form", fixture.port());
    page.eval(&format!("document.querySelector('iframe').src = '{url}'"))
        .discard()
        .await
        .unwrap();
    frame(page, host, "/form").await
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_iframe_that_navigates_or_changes_process_is_followed() {
    let fixture = fixture(&["b.test"]).await;
    for launch in support::site_isolated_modes() {
        let browser = launch.await.unwrap();
        let page = browser.new_page(&fixture.url).await.unwrap();
        let id = frame(&page, "b.test", "/form").await;
        click_counts(&page, &id, "b.test").await;
        // To another site's process, into the page's own, and out again.
        for host in ["c.test", "a.test", "b.test", "a.test", "c.test"] {
            assert_eq!(
                show(&page, &fixture, host).await,
                id,
                "the frame is the same"
            );
            click_counts(&page, &id, host).await;
        }
        browser.close().await.unwrap();
    }
}

// Regression: the iframe's old node id named a node of the page around it, whose
// box was reported.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn the_box_of_an_element_that_went_with_its_iframes_process_is_no_other_nodes() {
    let fixture = fixture(&["b.test"]).await;
    for launch in support::site_isolated_modes() {
        let browser = launch.await.unwrap();
        let page = browser.new_page(&fixture.url).await.unwrap();
        let id = frame(&page, "b.test", "/form").await;
        // Every low id names a node of the page that has a box.
        page.eval(
            "for (let i = 0; i < 300; i++) document.body.append(document.createElement('p'), 'x')",
        )
        .discard()
        .await
        .unwrap();
        page.eval::<usize>("document.querySelectorAll('*').length")
            .await
            .unwrap();
        page.locator("p").all().await.unwrap();
        let go = page.locator("#go").in_frame(id.clone());
        let go = go.element().await.unwrap();
        assert!(go.bounding_box().await.unwrap().is_some());
        show(&page, &fixture, "a.test").await;
        let error = go.bounding_box().await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::TargetStale, "{error}");
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn reads_racing_an_iframe_navigation_see_one_of_its_documents_or_fail() {
    let fixture = fixture(&["b.test"]).await;
    for launch in support::site_isolated_modes() {
        let browser = launch.await.unwrap();
        let page = browser.new_page(&fixture.url).await.unwrap();
        let id = frame(&page, "b.test", "/form").await;
        let reader = tokio::spawn({
            let (page, id) = (page.clone(), id.clone());
            async move {
                let mut seen = 0;
                loop {
                    if let Ok(host) = text(&page, &id, "#host").await {
                        assert!(["", "a.test", "b.test", "c.test"].contains(&host.as_str()));
                        seen += 1;
                    }
                    if let Ok(go) = page.locator("#go").in_frame(id.clone()).element().await {
                        if let Ok(Some(shown)) = go.bounding_box().await {
                            // The button is inside the iframe, wherever that goes.
                            assert!(shown.x >= 5.0 && shown.x < 420.0, "{shown:?}");
                            assert!(shown.y >= 5.0 && shown.y < 140.0, "{shown:?}");
                        }
                    }
                    if page.eval::<bool>("window.done === true").await.unwrap() {
                        return seen;
                    }
                }
            }
        });
        for _ in 0..4 {
            for host in ["c.test", "a.test", "b.test"] {
                show(&page, &fixture, host).await;
            }
        }
        click_counts(&page, &id, "b.test").await;
        page.eval("window.done = true").discard().await.unwrap();
        assert!(reader.await.unwrap() > 0);
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_removed_iframe_is_gone_for_reads_boxes_and_clicks() {
    let fixture = fixture(&["b.test", "c.test"]).await;
    for launch in support::site_isolated_modes() {
        let browser = launch.await.unwrap();
        let page = browser.new_page(&fixture.url).await.unwrap();
        let removed = frame(&page, "b.test", "/form").await;
        let kept = frame(&page, "c.test", "/form").await;
        let go = element(&page, &removed, "#go").await;
        page.eval("document.querySelector('iframe').remove()")
            .discard()
            .await
            .unwrap();
        assert!(go.text().await.is_err());
        assert!(go.bounding_box().await.is_err());
        assert!(go
            .click()
            .timeout(Duration::from_millis(500))
            .await
            .is_err());
        assert!(text(&page, &removed, "#host").await.is_err());
        // The frame now in its place got none of it.
        assert_eq!(text(&page, &kept, "#n").await.unwrap(), "0");
        click_counts(&page, &kept, "c.test").await;

        // A page Chrome keeps for "back" still has its frames; they are not
        // this document's.
        let id = page.target_id().clone();
        page.goto(format!("http://a.test:{}/form", fixture.port()))
            .await
            .unwrap();
        assert_eq!(&id, page.target_id());
        assert!(text(&page, &kept, "#host").await.is_err());
        assert!(page
            .eval::<i32>("1")
            .frame(Frame::Id(kept.clone()))
            .await
            .is_err());
        assert!(page
            .frame_point_to_viewport(&kept, 10.0, 10.0, eoka::PointCheck::Geometry)
            .await
            .is_err());
        page.act(eoka::Action::History { delta: -1 }).await.unwrap();
        let kept = frame(&page, "c.test", "/form").await;
        click_counts(&page, &kept, "c.test").await;
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_crashed_iframe_fails_and_its_replacement_works() {
    let fixture = fixture(&["b.test"]).await;
    for launch in support::site_isolated_modes() {
        let browser = launch.await.unwrap();
        let page = browser.new_page(&fixture.url).await.unwrap();
        let id = frame(&page, "b.test", "/form").await;
        let go = element(&page, &id, "#go").await;
        let frames = page.frames().await.unwrap();
        let session = frames.iter().find(|f| f.info.id == id).unwrap().session();
        // chrome://kill ends the renderer; Page.crash can leave it hung.
        let kill = json!({"url": "chrome://kill", "frameId": id});
        session
            .send::<_, Value>("Page.navigate", &kill)
            .await
            .unwrap();
        let read = tokio::time::timeout(Duration::from_secs(20), go.text()).await;
        assert!(read.expect("a read of a crashed frame hung").is_err());
        let id = show(&page, &fixture, "c.test").await;
        click_counts(&page, &id, "c.test").await;
        let id = show(&page, &fixture, "b.test").await;
        click_counts(&page, &id, "b.test").await;
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_crashed_iframe_leaves_the_rest_of_the_page_usable() {
    let fixture = fixture(&["b.test", "c.test"]).await;
    for launch in support::site_isolated_modes() {
        let browser = launch.await.unwrap();
        let page = browser.new_page(&fixture.url).await.unwrap();
        let dead = frame(&page, "b.test", "/form").await;
        let alive = frame(&page, "c.test", "/form").await;
        let frames = page.frames().await.unwrap();
        let session = frames.iter().find(|f| f.info.id == dead).unwrap().session();
        let kill = json!({"url": "chrome://kill", "frameId": dead});
        session
            .send::<_, Value>("Page.navigate", &kill)
            .await
            .unwrap();
        drop(frames);

        // Reads say what happened, not that the page does not answer.
        let crashed = async {
            loop {
                match text(&page, &dead, "#host").await {
                    Err(error) if error.code() == ErrorCode::TargetCrashed => break,
                    _ => tokio::time::sleep(Duration::from_millis(20)).await,
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(20), crashed)
            .await
            .expect("no read reported the crash");
        let frames = page.frames().await.unwrap();
        let ids: Vec<_> = frames.iter().skip(1).map(|f| &f.info.id).collect();
        assert_eq!(ids, [&dead, &alive]);
        // Text is searched in every frame, past the crashed one.
        let found = page.locator(LocatorSpec::text("c.test")).element().await;
        assert_eq!(found.unwrap().text().await.unwrap(), "c.test");
        let missing = page.locator(LocatorSpec::text("b.test")).exists().await;
        assert!(!missing.unwrap());
        click_counts(&page, &alive, "c.test").await;

        let dead = show(&page, &fixture, "b.test").await;
        click_counts(&page, &dead, "b.test").await;
        browser.close().await.unwrap();
    }
}

/// Cross-site iframes with a form each, which can be made to hang.
struct Hanging {
    fixture: HttpFixture,
    asked: Arc<Notify>,
    answer: Arc<Notify>,
}

impl Hanging {
    /// A page with two such iframes.
    async fn start() -> Self {
        let top = |port: &str| {
            ["b.test", "c.test"]
                .map(|host| format!("<iframe src='http://{host}:{port}/form'></iframe>"))
                .concat()
        };
        Self::around(top).await
    }

    /// The page that `top` makes for the server's port. `/deep?b,c` is a form
    /// with an iframe on `b.test` that is one with an iframe on `c.test`.
    async fn around(top: fn(&str) -> String) -> Self {
        let (asked, answer) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let (hangs, goes_on) = (Arc::clone(&asked), Arc::clone(&answer));
        let fixture = HttpFixture::start(move |request| {
            let (hangs, goes_on) = (Arc::clone(&hangs), Arc::clone(&goes_on));
            async move {
                let port = request.headers["host"].rsplit(':').next().unwrap();
                Response::html(&match request.target.as_str() {
                    "/" => top(port),
                    "/hang" => {
                        hangs.notify_one();
                        goes_on.notified().await;
                        String::new()
                    }
                    path => match path.strip_prefix("/deep?") {
                        Some(hosts) if !hosts.is_empty() => {
                            let (host, rest) = hosts.split_once(',').unwrap_or((hosts, ""));
                            format!("{FORM}<iframe src='http://{host}.test:{port}/deep?{rest}'></iframe>")
                        }
                        _ => FORM.to_owned(),
                    },
                })
            }
        })
        .await;
        Self {
            fixture,
            asked,
            answer,
        }
    }

    fn url(&self) -> String {
        format!("http://a.test:{}/", self.fixture.port())
    }

    /// Blocks the frame's process as an endless loop does, but without taking a
    /// processor, until `answer`. Then the frame runs `after`.
    async fn hang(&self, page: &Page, frame: &FrameId, after: &str) {
        page.eval::<()>(&format!(
            "setTimeout(() => {{
                const request = new XMLHttpRequest();
                request.open('GET', '/hang', false);
                request.send();
                {after}
            }}, 0)"
        ))
        .frame(Frame::Id(frame.clone()))
        .discard()
        .await
        .unwrap();
        self.asked.notified().await;
    }
}

/// An iframe whose script never yields costs the rest of the page one wait of a
/// few seconds, and is read again once it goes on.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_iframe_that_hangs_leaves_the_rest_of_the_page_usable() {
    let hanging = Hanging::start().await;
    for browser in browsers().await {
        let page = browser.new_page(&hanging.url()).await.unwrap();
        let stuck = frame(&page, "b.test", "/form").await;
        let alive = frame(&page, "c.test", "/form").await;
        hanging.hang(&page, &stuck, "").await;

        let found = page.locator(LocatorSpec::text("c.test")).element().await;
        assert_eq!(found.unwrap().text().await.unwrap(), "c.test");
        let missing = page.locator(LocatorSpec::text("b.test")).exists().await;
        assert!(!missing.unwrap());
        let mut events = page.session().transport().subscribe();
        let frames = page.frames().await.unwrap();
        let ids: Vec<_> = frames.iter().skip(1).map(|f| &f.info.id).collect();
        assert_eq!(ids, [&stuck, &alive]);
        assert!(frames[1].info.url.contains("b.test"), "{frames:?}");
        // It is not asked again.
        assert_eq!(attached(&mut events), 1);
        let world = json!({"frameId": stuck});
        let read = frames[1].session();
        let read = read.send::<_, Value>("Page.createIsolatedWorld", &world);
        let error = read.await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::Unresponsive, "{error}");
        drop(frames);
        // Nor is it waited for when something is to go.
        page.wait_until(Expectation::hidden(LocatorSpec::text("spinner")))
            .timeout(Duration::from_secs(20))
            .await
            .unwrap();

        hanging.answer.notify_one();
        page.wait_until(Expectation::visible(LocatorSpec::text("b.test")))
            .timeout(Duration::from_secs(20))
            .await
            .unwrap();
        click_counts(&page, &stuck, "b.test").await;
        browser.close().await.unwrap();
    }
}

/// Regression: iframes of one site share a process, and each that hung with it
/// inside another one cost a wait of its own.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn nested_iframes_of_a_process_that_hangs_cost_one_wait() {
    let hanging = Hanging::around(|port| {
        format!("<iframe src='http://b.test:{port}/deep?d,b,d,b,c'></iframe>")
    })
    .await;
    for browser in browsers().await {
        let page = browser.new_page(&hanging.url()).await.unwrap();
        let innermost = frame(&page, "c.test", "/deep?").await;
        laid_out(&page, &innermost).await;
        let stuck = frame(&page, "b.test", "/deep?d,b,d,b,c").await;
        hanging.hang(&page, &stuck, "").await;

        let started = std::time::Instant::now();
        let missing = page.locator(LocatorSpec::text("b.test")).exists().await;
        assert!(!missing.unwrap());
        let took = started.elapsed();
        assert!(took < Duration::from_secs(7), "{took:?}");
        // Those of other sites inside them are searched. A busy machine may have
        // held up one of these too, and then a single look goes past it.
        for host in ["c.test", "d.test"] {
            page.wait_until(Expectation::visible(LocatorSpec::text(host).nth(0)))
                .timeout(Duration::from_secs(20))
                .await
                .unwrap();
        }
        hanging.answer.notify_one();
        page.wait_until(Expectation::visible(LocatorSpec::text("b.test").nth(0)))
            .timeout(Duration::from_secs(20))
            .await
            .unwrap();
        browser.close().await.unwrap();
    }
}

/// Regression: `exists` said no, and a wait for something to go succeeded, for
/// an element in an iframe that only hung.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_hanging_iframe_that_was_used_is_not_taken_for_empty() {
    let hanging = Hanging::start().await;
    for browser in browsers().await {
        let page = browser.new_page(&hanging.url()).await.unwrap();
        let stuck = frame(&page, "b.test", "/form").await;
        frame(&page, "c.test", "/form").await;
        let inside = || page.locator(LocatorSpec::text("b.test"));
        assert!(inside().exists().await.unwrap());
        let after = "document.body.textContent = 'done'";
        hanging.hang(&page, &stuck, after).await;

        for error in [
            inside().exists().await.err(),
            inside().count().await.err(),
            inside().state().await.err(),
            inside().all().await.err(),
        ] {
            let error = error.expect("the iframe cannot tell");
            assert_eq!(error.code(), ErrorCode::Unresponsive, "{error}");
        }
        let gone = |seconds| {
            page.wait_until(Expectation::hidden(LocatorSpec::text("b.test")))
                .timeout(Duration::from_secs(seconds))
        };
        let error = gone(1).await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::Timeout, "{error}");
        assert!(error.message().contains("does not answer"), "{error}");
        // What the rest of the page shows is as certain as ever.
        let outside = page.locator(LocatorSpec::text("c.test"));
        assert!(outside.exists().await.unwrap());

        let answers = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            hanging.answer.notify_one();
        };
        let gone = std::future::IntoFuture::into_future(gone(20));
        let (gone, ()) = futures_util::future::join(gone, answers).await;
        gone.unwrap();
        let shown = page.eval::<String>("document.body.textContent");
        let shown = shown.frame(Frame::Id(stuck)).await.unwrap();
        assert_eq!(shown, "done", "the wait ended before the iframe answered");
        assert!(!inside().exists().await.unwrap());
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn nested_iframes_in_closed_roots_scrolled_and_scaled_take_clicks() {
    let fixture = fixture(&["b.test"]).await;
    let port = fixture.port();
    for launch in support::site_isolated_modes() {
        let browser = launch.await.unwrap();
        // Cross-site in cross-site, same-site in cross-site and the reverse.
        for hosts in [
            "b.test,c.test",
            "b.test,b.test",
            "a.test,b.test",
            "b.test,a.test,c.test",
        ] {
            let page = browser
                .new_page(&format!("http://a.test:{port}/nest?{hosts}"))
                .await
                .unwrap();
            let host = hosts.rsplit(',').next().unwrap();
            let id = frame(&page, host, "/form").await;
            click_counts(&page, &id, host).await;
            page.eval(
                "(() => { const frame = document.querySelector('iframe');
                    document.body.style.height = '3000px';
                    frame.style.cssText += ';position:absolute;top:900px;transform-origin:0 0;transform:scale(1.5)';
                    scrollTo(0, 850); })()",
            )
            .discard()
            .await
            .unwrap();
            click_counts(&page, &id, host).await;
            // The top iframe under an opaque cover takes no click.
            page.eval("(() => { const cover = document.body.appendChild(document.createElement('div')); cover.id = 'cover'; cover.style = 'position:fixed;inset:0;z-index:9;background:#fff' })()")
                .discard()
                .await
                .unwrap();
            let covered = page.locator("#go").in_frame(id.clone()).click();
            assert!(covered.timeout(Duration::from_secs(1)).await.is_err());
            assert_eq!(text(&page, &id, "#n").await.unwrap(), "2");
            browser.close_tab(page.target_id()).await.unwrap();
        }
        let page = browser
            .new_page(&format!("http://a.test:{port}/form"))
            .await
            .unwrap();
        page.eval(&format!(
            "(() => {{ const host = document.body.appendChild(document.createElement('div'));
                host.attachShadow({{mode: 'closed'}}).innerHTML =
                    `<iframe src='http://b.test:{port}/nest?c.test' width=600 height=300></iframe>`; }})()"
        ))
        .discard()
        .await
        .unwrap();
        let id = frame(&page, "c.test", "/form").await;
        click_counts(&page, &id, "c.test").await;
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn reads_started_together_in_a_new_document_all_succeed() {
    let fixture = fixture(&["b.test"]).await;
    for launch in support::site_isolated_modes() {
        let browser = launch.await.unwrap();
        let page = browser.new_page(&fixture.url).await.unwrap();
        frame(&page, "b.test", "/form").await;
        for host in ["c.test", "b.test", "a.test", "c.test", "b.test"] {
            let id = &show(&page, &fixture, host).await;
            let reads = (0..8).map(|_| text(&page, id, "#host"));
            for read in futures_util::future::join_all(reads).await {
                assert_eq!(read.unwrap(), host);
            }
        }
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn boxes_in_a_same_site_child_of_a_cross_site_iframe_are_where_they_show() {
    let fixture = HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        let child = |host: &str, path: &str, style: &str| {
            format!("<body style='margin:0'><iframe src='http://{host}:{port}/{path}' style='position:absolute;{style}'></iframe>")
        };
        Response::html(&match request.target.split_once('?') {
            Some(("/", host)) => child(
                "b.test",
                &format!("middle?{host}"),
                "left:60px;top:70px;width:500px;height:400px;border:5px solid;padding:2px",
            ),
            Some((_, host)) => child(
                host,
                "inner",
                "left:30px;top:40px;width:320px;height:200px;border:3px solid;padding:4px",
            ),
            None => "<body style='margin:0;overflow:hidden'><p id=host></p>\
                <div id=spot style='position:absolute;left:40px;top:50px;width:80px;height:60px'></div>\
                <div id=wide style='position:absolute;left:0;right:0;top:120px;height:80px'></div>\
                <div id=cut style='position:absolute;left:300px;top:0;width:80px;height:60px'></div>\
                <script>host.textContent=location.hostname</script>"
                .to_owned(),
        })
    })
    .await;
    // The page's content box edge, the outer iframe's and the inner one's.
    let origin = (60.0 + 7.0 + 30.0 + 7.0, 70.0 + 7.0 + 40.0 + 7.0);
    for launch in support::site_isolated_modes() {
        let browser = launch.await.unwrap();
        for host in ["b.test", "c.test"] {
            let url = format!("http://a.test:{}/?{host}", fixture.port());
            let page = browser.new_page(&url).await.unwrap();
            let id = frame(&page, host, "/inner").await;
            for (selector, [x, y, width, height]) in [
                ("#spot", [40.0, 50.0, 80.0, 60.0]),
                // Reaches the right and bottom edges of its iframe.
                ("#wide", [0.0, 120.0, 320.0, 80.0]),
            ] {
                let shown = element(&page, &id, selector).await.bounding_box().await;
                let shown = shown.unwrap().unwrap();
                assert_eq!(
                    [shown.x, shown.y, shown.width, shown.height],
                    [origin.0 + x, origin.1 + y, width, height],
                    "{selector} in {host}"
                );
            }
            // Its right half is past its iframe's edge.
            let cut = element(&page, &id, "#cut").await.bounding_box().await;
            if host == "c.test" {
                assert_eq!(cut.unwrap_err().code(), ErrorCode::TargetUnavailable);
            }
        }
        browser.close().await.unwrap();
    }
}

/// Every way an iframe is shown in the device scale tests: its style, and
/// where a point of its document shows on the page.
type Shown = (&'static str, fn(f64, f64) -> (f64, f64));

const SHOWN: [Shown; 5] = [
    ("", |x, y| (50.0 + x, 60.0 + y)),
    ("border:3px solid;padding:4px", |x, y| (57.0 + x, 67.0 + y)),
    ("width:401.5px;height:203.3px", |x, y| (50.0 + x, 60.0 + y)),
    ("transform:scale(1.5);transform-origin:0 0", |x, y| {
        (50.0 + x * 1.5, 60.0 + y * 1.5)
    }),
    ("zoom:1.5", |x, y| (75.0 + x * 1.5, 90.0 + y * 1.5)),
];

/// `/N` shows a document of buttons on b.test in an iframe styled like
/// `SHOWN[N]`; `/a-b`, `/b-b`, `/b-c` and `/b-a` put another iframe between
/// the page and it, the letters being the hosts of the two.
async fn buttons_fixture() -> HttpFixture {
    HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        let iframe = |host: &str, path: &str, style: &str| {
            format!("<body style='margin:0'><iframe src='http://{host}.test:{port}/{path}' style='position:absolute;border:0;left:50px;top:60px;width:400px;height:200px;{style}'></iframe>")
        };
        let path = request.target.trim_start_matches('/');
        let nested = path.split_once('-');
        Response::html(&if let Ok(shown) = path.parse::<usize>() {
            iframe("b", "leaf", SHOWN[shown].0)
        } else if let Some(("in", host)) = nested {
            iframe(host, "leaf", "left:20px;top:10px;width:300px;height:180px")
        } else if let Some((outer, inner)) = nested {
            iframe(outer, &format!("in-{inner}"), "")
        } else {
            // Any click anywhere is noted: what it hit, and where.
            "<body style='margin:0'><p id=host style='margin:0;position:absolute;left:150px'></p><b id=hit></b>\
            <style>button{border:0;position:absolute;width:40px;height:20px;padding:0}</style>\
            <button id=near style='left:20px;top:30px'></button>\
            <button id=beside style='left:62px;top:30px'></button>\
            <button id=low style='left:30px;top:150px'></button>\
            <button id=past style='left:480px;top:30px'></button>\
            <script>host.textContent=location.hostname;\
            addEventListener('click',e=>hit.textContent+=[e.target.id,e.clientX,e.clientY]+' ',true)</script>"
                .to_owned()
        })
    })
    .await
}

/// Launches a browser on a screen of scale 1, and one on a screen of scale 2.
fn screens() -> [(f64, eoka::Launch); 2] {
    let on_screen = |scale: &'static str| {
        support::pinned(move |c| {
            c.launch.extra_args.extend([
                format!("--force-device-scale-factor={scale}"),
                "--host-resolver-rules=MAP *.test 127.0.0.1".into(),
                "--no-proxy-server".into(),
                "--site-per-process".into(),
            ]);
        })
    };
    [(1.0, on_screen("1")), (2.0, on_screen("2"))]
}

/// Click `button` in `frame`; `Ok` if exactly that button got one click, at
/// its centre, and the error if none did.
async fn click_lands(case: &str, page: &Page, frame: &FrameId, button: &str) -> eoka::Result<()> {
    let hits = "(() => { const hits = hit.textContent; hit.textContent = ''; return hits; })()";
    let hits = || async {
        page.eval::<String>(hits)
            .frame(Frame::Id(frame.clone()))
            .await
    };
    hits().await.unwrap();
    let clicked = page
        .act(eoka::Action::Click {
            target: LocatorSpec::css(format!("#{button}")).in_frame(frame.clone()),
            pace: Some(eoka::Pace::Native),
            count: eoka::ClickCount::Single,
        })
        .await;
    let [x, y] = page
        .eval::<[f64; 2]>(&format!(
            "(() => {{ const r = {button}.getBoundingClientRect(); return [r.x + 20, r.y + 10]; }})()"
        ))
        .frame(Frame::Id(frame.clone()))
        .await
        .unwrap();
    let error = clicked.err();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let hits = loop {
        let hits = hits().await.unwrap();
        if error.is_some() || !hits.is_empty() || std::time::Instant::now() > deadline {
            break hits;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    if let Some(error) = error {
        assert_eq!(
            hits, "",
            "{case}, {button}: refused with {error}, yet clicked"
        );
        return Err(error);
    }
    let hit: Vec<&str> = hits.trim().split(',').collect();
    assert_eq!(hit.len(), 3, "{case}, {button}: {hits:?}");
    assert_eq!(hit[0], button, "{case}: {hits:?}");
    for (at, wanted) in [(hit[1], x), (hit[2], y)] {
        let at: f64 = at.parse().unwrap();
        assert!(
            (at - wanted).abs() <= 1.0,
            "{case}, {button}: {hits:?}, centre {x},{y}"
        );
    }
    Ok(())
}

/// Chrome sizes a cross-site iframe's viewport wrongly when the page's device
/// scale is not the screen's, yet draws and hits its content in place.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn clicks_in_a_cross_site_iframe_land_at_any_device_scale() {
    let fixture = buttons_fixture().await;
    let scales: [&[f64]; 2] = [&[1.0, 1.25, 3.0], &[1.0, 1.5]];
    for ((screen, launch), scales) in screens().into_iter().zip(scales) {
        let browser = launch.await.unwrap();
        let page = browser.new_blank_page().await.unwrap();
        for &scale in scales {
            page.set_viewport(Some(eoka::Viewport::new(1280, 900).scaled(scale)))
                .await
                .unwrap();
            for (index, (style, at)) in SHOWN.into_iter().enumerate() {
                let case = format!("scale {scale} on a screen of {screen}, {style:?}");
                page.goto(format!("http://a.test:{}/{index}", fixture.port()))
                    .await
                    .unwrap();
                let id = frame(&page, "b.test", "/leaf").await;
                let near = element(&page, &id, "#near").await;
                let shown = near.bounding_box().await;
                let shown = shown.unwrap_or_else(|e| panic!("{case}: {e}")).unwrap();
                let ((left, top), (right, bottom)) = (at(20.0, 30.0), at(60.0, 50.0));
                for (at, wanted) in [
                    (shown.x, left),
                    (shown.y, top),
                    (shown.x + shown.width, right),
                    (shown.y + shown.height, bottom),
                ] {
                    assert!((at - wanted).abs() <= 1.5, "{case}: {shown:?}");
                }
                for button in ["near", "beside", "low"] {
                    let landed = click_lands(&case, &page, &id, button).await;
                    landed.unwrap_or_else(|e| panic!("{case}, {button}: {e}"));
                }
                // Beyond the iframe's edge, though in its oversized viewport.
                let width = page.eval::<f64>("innerWidth").frame(Frame::Id(id.clone()));
                if width.await.unwrap() > 520.0 {
                    let past = element(&page, &id, "#past").await.bounding_box().await;
                    assert_eq!(past.unwrap_err().code(), ErrorCode::TargetUnavailable);
                    let past = click_lands(&case, &page, &id, "past").await;
                    past.unwrap_err();
                }
            }
        }
        browser.close().await.unwrap();
    }
}

/// With a second process between it and the page, Chrome sends input for an
/// iframe elsewhere under a device scale that is not the screen's.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_click_in_a_nested_iframe_lands_or_is_refused_at_any_device_scale() {
    let fixture = buttons_fixture().await;
    for (screen, launch) in screens() {
        let browser = launch.await.unwrap();
        let page = browser.new_blank_page().await.unwrap();
        for scale in [1.0, 1.5, 2.0] {
            page.set_viewport(Some(eoka::Viewport::new(1280, 900).scaled(scale)))
                .await
                .unwrap();
            for hosts in ["a-b", "b-b", "b-c", "b-a"] {
                let case = format!("scale {scale} on a screen of {screen}, {hosts}");
                page.goto(format!("http://a.test:{}/{hosts}", fixture.port()))
                    .await
                    .unwrap();
                let host = format!("{}.test", hosts.rsplit('-').next().unwrap());
                let id = frame(&page, &host, "/leaf").await;
                let shown = element(&page, &id, "#near").await.bounding_box().await;
                let landed = click_lands(&case, &page, &id, "near").await;
                let one_boundary = matches!(hosts, "a-b" | "b-b");
                if one_boundary || (scale - screen).abs() < 0.01 {
                    landed.unwrap_or_else(|e| panic!("{case}: {e}"));
                    let shown = shown.unwrap().unwrap();
                    assert!((shown.x - 90.0).abs() <= 1.5, "{case}: {shown:?}");
                    assert!((shown.y - 100.0).abs() <= 1.5, "{case}: {shown:?}");
                } else {
                    let refused = [landed.err(), shown.err()];
                    for error in refused.into_iter().flatten() {
                        assert_eq!(error.code(), ErrorCode::PreconditionFailed, "{case}");
                    }
                }
            }
        }
        browser.close().await.unwrap();
    }
}

/// Chrome sends input for some cross-site iframes, such as one with rounded
/// corners, to the page around it under a device scale that is not the
/// screen's: nothing may be pressed there.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_press_chrome_keeps_from_an_iframe_is_refused() {
    const PRESSES: &str = "const presses = [];\
        for (const type of ['mousedown', 'mouseup']) addEventListener(type, e => {\
            presses.push([type, e.clientX, e.clientY]);\
            document.body.dataset.presses = JSON.stringify(presses);\
        }, true)";
    const SEEN: &str = "JSON.parse(document.body.dataset.presses ?? '[]')";
    let fixture = HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        Response::html(&match request.target.strip_prefix("/?") {
            Some(radius) => format!(
                "<body style='margin:0'><iframe src='http://b.test:{port}/leaf' style='position:absolute;\
                left:50px;top:60px;width:400px;height:200px;border:0;border-radius:{radius}'></iframe>\
                <script>{PRESSES}</script>"
            ),
            None => format!(
                "<body style='margin:0'><p id=host></p><div id=go \
                style='position:absolute;left:20px;top:30px;width:40px;height:20px'></div>\
                <script>{PRESSES};host.textContent=location.hostname</script>"
            ),
        })
    })
    .await;
    let browser = support::site_isolated_browser().await;
    let page = browser.new_blank_page().await.unwrap();
    for (scale, radius) in [(1.0, "20px"), (1.5, "0"), (1.5, "20px")] {
        page.set_viewport(Some(eoka::Viewport::new(1280, 900).scaled(scale)))
            .await
            .unwrap();
        let url = format!("http://a.test:{}/?{radius}", fixture.port());
        page.goto(url).await.unwrap();
        let id = frame(&page, "b.test", "/leaf").await;
        let go = page.locator("#go").in_frame(id.clone());
        let case = format!("scale {scale}, radius {radius}");
        let dragged = go.drag(60.0, 20.0).await;
        let presses = || async {
            let inside = page.eval::<Value>(SEEN);
            let inside = inside.frame(Frame::Id(id.clone())).await.unwrap();
            let around = page.eval::<Value>(SEEN).await.unwrap();
            assert_eq!(around, json!([]), "{case}: pressed the page around it");
            inside
        };
        let inside = presses().await;
        if let Err(error) = dragged {
            assert_eq!(
                error.code(),
                ErrorCode::PreconditionFailed,
                "{case}: {error}"
            );
            assert_eq!(radius, "20px", "{case}: {error}");
            assert!(scale > 1.0, "{case}: {error}");
            assert_eq!(inside, json!([]), "{case}");
            let clicked = go.click().await.unwrap_err();
            assert_eq!(clicked.code(), ErrorCode::PreconditionFailed, "{case}");
            assert_eq!(presses().await, json!([]), "{case}");
        } else {
            assert_eq!(inside[0], json!(["mousedown", 40, 40]), "{case}");
            assert_eq!(inside[1][0], "mouseup", "{case}: {inside}");
            for (at, wanted) in [(&inside[1][1], 100.0), (&inside[1][2], 60.0)] {
                assert!(
                    (at.as_f64().unwrap() - wanted).abs() <= 1.0,
                    "{case}: {inside}"
                );
            }
        }
    }
    browser.close().await.unwrap();
}

/// A page that replaces its iframe once four characters are typed into it.
async fn replacing_server() -> HttpFixture {
    HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        Response::html(&match request.target.as_str() {
            "/" => format!(
                "<iframe src='http://b.test:{port}/form'></iframe><script>onmessage = () => {{
                 const next = document.createElement('iframe');
                 next.src = 'http://b.test:{port}/next';
                 document.querySelector('iframe').replaceWith(next); }}</script>"
            ),
            "/kept" => format!("<iframe src='http://b.test:{port}/next'></iframe>"),
            "/form" => {
                "<input oninput=\"value.length === 4 && parent.postMessage(1, '*')\">".to_owned()
            }
            _ => "<input>".to_owned(),
        })
    })
    .await
}

/// A relay to Chrome's debugging port that swallows the answer to the fourth
/// character typed through it.
async fn swallowing_an_answer(chrome: String) -> u16 {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{accept_async, connect_async};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (client, _) = listener.accept().await.unwrap();
        let (mut to_client, mut from_client) = accept_async(client).await.unwrap().split();
        let (chrome, _) = connect_async(chrome).await.unwrap();
        let (mut to_chrome, mut from_chrome) = chrome.split();
        let mut swallowed = None;
        loop {
            tokio::select! {
                Some(Ok(message)) = from_client.next() => {
                    let text = message.to_text().unwrap_or_default();
                    if let Ok(command) = serde_json::from_str::<Value>(text) {
                        if command["method"] == "Input.dispatchKeyEvent"
                            && command["params"]["text"] == "d"
                        {
                            swallowed = swallowed.or(Some(command["id"].clone()));
                        }
                    }
                    to_chrome.send(message).await.unwrap();
                }
                Some(Ok(message)) = from_chrome.next() => {
                    let text = message.to_text().unwrap_or_default();
                    let reply = serde_json::from_str::<Value>(text).unwrap_or_default();
                    if swallowed.is_none() || swallowed.as_ref() != reply.get("id") {
                        to_client.send(message).await.unwrap();
                    }
                }
                else => break,
            }
        }
    });
    port
}

// Regression: now and then Chrome never answers a key that goes to an iframe
// just as the page replaces it. Typing waited for it until the deadline.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn typing_ends_when_its_iframe_took_the_answer_to_a_key_with_it() {
    let server = replacing_server().await;
    let owner = support::site_isolated(eoka::Mode::Plain).await.unwrap();
    let port = swallowing_an_answer(owner.endpoint().unwrap().to_owned()).await;
    let browser = eoka::Browser::connect(format!("ws://127.0.0.1:{port}/"))
        .await
        .unwrap();
    let url = format!("http://a.test:{}/", server.port());
    let page = browser.new_page(&url).await.unwrap();
    let text = "abcdefgh".repeat(2);
    let fill = page.locator("input").fill(&text).human();
    let error = fill.timeout(Duration::from_secs(60)).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetStale, "{error}");
    owner.close().await.unwrap();
}

// Regression: the session that went with the iframe read as a closed tab.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_iframe_replaced_while_it_is_filled_is_stale_unless_the_tab_closed() {
    let server = replacing_server().await;
    let url = format!("http://a.test:{}/", server.port());
    let text = "abcdefgh".repeat(8);
    for launch in support::site_isolated_modes() {
        let browser = launch.await.unwrap();
        let page = browser.new_page(&url).await.unwrap();
        let error = page.locator("input").fill(&text).human().await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::TargetStale, "{error}");
        assert!(!error.is_retryable());

        let page = browser.new_page(&format!("{url}kept")).await.unwrap();
        let field = page.locator("input");
        let close = async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            browser.close_tab(page.target_id()).await.unwrap();
        };
        let typing = std::future::IntoFuture::into_future(field.fill(&text).human());
        let (error, ()) = futures_util::future::join(typing, close).await;
        let error = error.unwrap_err();
        assert_eq!(error.code(), ErrorCode::TargetClosed, "{error}");
        browser.close().await.unwrap();
    }
}

/// The iframe's renderer hears of each new size a frame after its element has
/// it, so while it changes size the two are measured apart.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_iframe_that_changes_size_can_be_clicked_and_measured() {
    let fixture = fixture(&["b.test"]).await;
    for launch in support::site_isolated_modes() {
        let browser = launch.await.unwrap();
        let page = browser.new_page(&fixture.url).await.unwrap();
        let id = frame(&page, "b.test", "/form").await;
        page.eval("document.documentElement.style.height = '100%'")
            .frame(Frame::Id(id.clone()))
            .discard()
            .await
            .unwrap();
        page.eval("document.querySelector('iframe').style.transition = 'height .8s linear'")
            .discard()
            .await
            .unwrap();
        let root = element(&page, &id, "html").await;
        for round in 0..4 {
            let height = [120, 800][(round + 1) % 2];
            page.eval(&format!(
                "document.querySelector('iframe').style.height = '{height}px'"
            ))
            .discard()
            .await
            .unwrap();
            // Measured on its own, for it comes too late after a click.
            if round < 2 {
                click_counts(&page, &id, "b.test").await;
            } else {
                let shown = root.bounding_box().await.unwrap().unwrap();
                assert!((119.0..=801.0).contains(&shown.height), "{shown:?}");
            }
            page.eval("Promise.all(document.getAnimations().map(a => a.finished))")
                .discard()
                .await
                .unwrap();
        }
        assert_eq!(text(&page, &id, "#n").await.unwrap(), "2");
        browser.close().await.unwrap();
    }
}

/// A page with a wide iframe between `#left` and `#right`, from x = 150 to
/// 650. It notes the pointer events it gets
/// itself, and in `#last` the last one with a button.
const AROUND_AN_IFRAME: &str = "<!doctype html><body style='margin:0;height:600px'>\
    <style>button{position:absolute;top:250px;width:60px;height:40px}\
    iframe{position:absolute;left:150px;top:0;width:500px;height:600px;border:0}</style>\
    <button id=left style='left:50px'>L</button><button id=right style='left:720px'>R</button>\
    <script>var seen=[];for(const type of ['mousemove','mousedown','mouseup','click'])\
    addEventListener(type,e=>{seen.push([type,e.clientX,e.target.id]);\
    if(type!=='mousemove')last.textContent=type},true)</script><b id=last></b>\
    <iframe src='http://b.test:PORT/form'></iframe>";

/// Chrome answers no pointer move over an iframe that hangs. One that only
/// passes over it still gets where it goes, and presses once.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn the_pointer_passes_an_iframe_that_hangs() {
    let (asked, answer) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let (hangs, goes_on) = (Arc::clone(&asked), Arc::clone(&answer));
    let fixture = HttpFixture::start(move |request| {
        let (hangs, goes_on) = (Arc::clone(&hangs), Arc::clone(&goes_on));
        async move {
            let port = request.headers["host"].rsplit(':').next().unwrap();
            Response::html(&match request.target.as_str() {
                "/" => AROUND_AN_IFRAME.replace("PORT", port),
                "/hang" => {
                    hangs.notify_one();
                    goes_on.notified().await;
                    String::new()
                }
                _ => FORM.to_owned(),
            })
        }
    })
    .await;
    let browser = support::site_isolated_browser().await;
    let url = format!("http://a.test:{}/", fixture.port());
    let page = browser.new_page(&url).await.unwrap();
    let stuck = frame(&page, "b.test", "/form").await;
    // From here every way to `#right` and back crosses the iframe.
    page.locator("#left").click().human().await.unwrap();
    page.eval::<()>(
        "setTimeout(() => {
            const request = new XMLHttpRequest();
            request.open('GET', '/hang', false);
            request.send();
        }, 0)",
    )
    .frame(Frame::Id(stuck.clone()))
    .discard()
    .await
    .unwrap();
    asked.notified().await;

    // What the page got since the last look: the moves on the far side of the
    // iframe, then the events with a button.
    let seen = |right: bool| {
        let read = format!(
            "last.textContent='',seen.splice(0).filter(([type,x])=>type!=='mousemove'||(x>=650)==={right})\
             .map(([type,,id])=>type==='mousemove'?type:type+' '+id)"
        );
        let page = page.clone();
        async move {
            let mut seen: Vec<String> = page.eval(&read).await.unwrap();
            seen.dedup();
            seen
        }
    };
    seen(true).await;
    let receipt = page.locator("#right").click().human().await.unwrap();
    assert_eq!(receipt.dispatch, DispatchState::Acknowledged);
    page.wait_until(Expectation::text("#last", "click"))
        .await
        .unwrap();
    let click = [
        "mousemove",
        "mousedown right",
        "mouseup right",
        "click right",
    ];
    assert_eq!(seen(true).await, click);

    page.locator("#left").hover().human().await.unwrap();
    assert_eq!(seen(false).await, ["mousemove"]);

    // The moves of a drag over the iframe are part of the action: whether they
    // arrived there is not known.
    // The click after it goes to what holds both buttons.
    let receipt = page.locator("#left").drag(670.0, 0.0).await.unwrap();
    assert_eq!(receipt.dispatch, DispatchState::MayHaveBeenSent);
    page.wait_until(Expectation::text("#last", "click"))
        .await
        .unwrap();
    let drag = ["mousedown left", "mousemove", "mouseup right", "click "];
    assert_eq!(seen(true).await, drag);

    // Input for the iframe itself is not reported as done.
    let inside = page.locator("#go").in_frame(stuck);
    let error = inside.click().human().await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Unresponsive, "{error}");
    answer.notify_one();
    browser.close().await.unwrap();
}

/// Regression: a drop is only done once every move of the drag is answered, so
/// one on the far side of an iframe that hangs never was. One that is busy for
/// longer than a move is usually waited for still gets the drag's moves.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_html_drag_passes_an_iframe_that_hangs_or_is_busy() {
    let hanging = Hanging::around(|port| AROUND_AN_IFRAME.replace("PORT", port)).await;
    let browser = support::site_isolated_browser().await;
    for busy in [true, false] {
        let page = browser.new_page(&hanging.url()).await.unwrap();
        let stuck = frame(&page, "b.test", "/form").await;
        page.eval::<()>(
            "left.draggable = true;
            left.ondragstart = e => e.dataTransfer.setData('text', 'x');
            right.ondragover = e => e.preventDefault();
            right.ondrop = e => last.textContent = 'dropped ' + e.dataTransfer.getData('text')",
        )
        .discard()
        .await
        .unwrap();
        if busy {
            let work = "setTimeout(() => {
                const end = Date.now() + 3000;
                while (Date.now() < end);
            }, 0)";
            let work = page.eval::<()>(work).frame(Frame::Id(stuck)).discard();
            work.await.unwrap();
        } else {
            hanging.hang(&page, &stuck, "").await;
        }
        let receipt = page.locator("#left").drag(670.0, 0.0).await.unwrap();
        assert_eq!(receipt.dispatch, DispatchState::Acknowledged);
        page.wait_until(Expectation::text("#last", "dropped x"))
            .await
            .unwrap();
    }
    hanging.answer.notify_one();
    browser.close().await.unwrap();
}

/// Regression: an iframe that is not drawn has no box, and with it the drag
/// forgot where the others that hang are.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_html_drag_passes_an_iframe_that_hangs_beside_a_hidden_one() {
    let hanging = Hanging::around(|port| {
        AROUND_AN_IFRAME.replace("PORT", port)
            + &format!("<iframe src='http://b.test:{port}/hidden' style='display:none'></iframe>")
    })
    .await;
    let browser = support::site_isolated_browser().await;
    let page = browser.new_page(&hanging.url()).await.unwrap();
    frame(&page, "b.test", "/hidden").await;
    let stuck = frame(&page, "b.test", "/form").await;
    page.eval::<()>(
        "left.draggable = true;
        left.ondragstart = e => e.dataTransfer.setData('text', 'x');
        right.ondragover = e => e.preventDefault();
        right.ondrop = e => last.textContent = 'dropped ' + e.dataTransfer.getData('text')",
    )
    .discard()
    .await
    .unwrap();
    hanging.hang(&page, &stuck, "").await;
    let receipt = page.locator("#left").drag(670.0, 0.0).await.unwrap();
    assert_eq!(receipt.dispatch, DispatchState::Acknowledged);
    page.wait_until(Expectation::text("#last", "dropped x"))
        .await
        .unwrap();
    hanging.answer.notify_one();
    browser.close().await.unwrap();
}

/// Regression: the moves of a drag that a page was too busy for reached it as
/// one, though a library may need several to follow.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_page_that_stands_still_in_a_drag_gets_every_move_of_it() {
    let hanging = Hanging::around(|port| AROUND_AN_IFRAME.replace("PORT", port)).await;
    let browser = support::site_isolated_browser().await;
    let page = browser.new_page(&hanging.url()).await.unwrap();
    frame(&page, "b.test", "/form").await;
    let mut moves = Vec::new();
    for stands_still in [0, 2500] {
        let script = format!(
            "seen.splice(0);
            left.onmousedown = e => {{
                e.preventDefault();
                addEventListener('mousemove', () => {{
                    const end = Date.now() + {stands_still};
                    while (Date.now() < end);
                }}, {{once: true}});
            }}"
        );
        page.eval::<()>(&script).discard().await.unwrap();
        let receipt = page.locator("#left").drag(0.0, 200.0).await.unwrap();
        assert_eq!(receipt.dispatch, DispatchState::Acknowledged);
        let count = "seen.splice(0).filter(([type]) => type === 'mousemove').length";
        moves.push(page.eval::<usize>(count).await.unwrap());
    }
    assert!(moves[0] > 10, "{moves:?}");
    // One more or less where the pointer came from.
    assert!(moves[0].abs_diff(moves[1]) <= 1, "{moves:?}");
    browser.close().await.unwrap();
}

/// The iframe's page is replaced by another site's while it handles the pointer
/// that is on its way to press the button in it. Regression: Chrome never
/// answers that move, and the click waited for it until its deadline.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_click_goes_on_in_the_page_that_replaces_its_iframes_page() {
    let moved = Arc::new(Notify::new());
    let fixture = HttpFixture::start(move |request| {
        let moved = Arc::clone(&moved);
        async move {
            let port = request.headers["host"].rsplit(':').next().unwrap();
            Response::html(&match request.target.as_str() {
                "/" => format!(
                    "<iframe id=f src='http://b.test:{port}/busy' style='width:400px;height:120px'></iframe>\
                     <script>fetch('/wait').then(()=>{{f.src='http://c.test:{port}/form'}})</script>"
                ),
                "/busy" => format!(
                    "{FORM}<script>addEventListener('mousemove',()=>{{\
                     const never=new XMLHttpRequest();never.open('GET','/moved',false);never.send()}})</script>"
                ),
                "/moved" => {
                    moved.notify_one();
                    std::future::pending().await
                }
                "/wait" => {
                    moved.notified().await;
                    String::new()
                }
                _ => FORM.to_owned(),
            })
        }
    })
    .await;
    for browser in browsers().await {
        let page = browser.new_blank_page().await.unwrap();
        let url = format!("http://a.test:{}/", fixture.port());
        page.goto(url).await.unwrap();
        frame(&page, "b.test", "busy").await;
        let click = page.locator("#go").click();
        click.timeout(Duration::from_secs(12)).await.unwrap();
        let after = frame(&page, "c.test", "form").await;
        assert_eq!(text(&page, &after, "#n").await.unwrap(), "1");
        browser.close().await.unwrap();
    }
}
