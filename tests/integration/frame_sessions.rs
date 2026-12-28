//! Elements inside cross-site iframes: which frames a read touches, and that
//! nothing is read or clicked in a frame other than the one named.

use std::time::Duration;

use crate::support::{self, HttpFixture, Response};
use eoka::cdp::CdpEvent;
use eoka::{Browser, Element, ErrorCode, Expectation, Frame, FrameId, LocatorSpec, Page};
use serde_json::{json, Value};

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
    let [stealth, plain] = browsers().await;
    for (browser, per_read) in [(&stealth, 0), (&plain, 1)] {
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
    }
    for browser in [stealth, plain] {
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
    for browser in browsers().await {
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

#[tokio::test]
#[ignore = "requires Chrome"]
async fn reads_racing_an_iframe_navigation_see_one_of_its_documents_or_fail() {
    let fixture = fixture(&["b.test"]).await;
    for browser in browsers().await {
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
    for browser in browsers().await {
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
    for browser in browsers().await {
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
    for browser in browsers().await {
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

#[tokio::test]
#[ignore = "requires Chrome"]
async fn nested_iframes_in_closed_roots_scrolled_and_scaled_take_clicks() {
    let fixture = fixture(&["b.test"]).await;
    let port = fixture.port();
    for browser in browsers().await {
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
    for browser in browsers().await {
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
    for browser in browsers().await {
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
