//! Pointer actions on targets the top page does not show: inside an iframe
//! that is out of view, and far down a long page.

use std::time::Duration;

use crate::support::{self, HttpFixture, Response};
use eoka::{Browser, ErrorCode, Expectation, Frame, FrameId, LocatorSpec, Page};

const FORM: &str = "<body style='margin:0'><p id=host></p><input id=name>\
    <button id=go onclick='n.textContent++'>Go</button><b id=n>0</b>\
    <div id=grip style='width:60px;height:20px' onmousedown='this.dataset.held=1'>grip</div>\
    <button id=fixed style='position:fixed;top:0;right:0' onclick='n.textContent++'>Fixed</button>\
    <script>host.textContent=location.hostname</script>";

/// How the top page places its iframe out of view, and how far down it starts.
const LAYOUTS: [(&str, &str, u32); 4] = [
    ("below the fold", "<div style='height:3000px'></div>FRAME<div style='height:3000px'></div>", 0),
    (
        "in a scroller below the fold",
        "<div style='height:2000px'></div><div style='height:300px;overflow:auto'>\
            <div style='height:2000px'></div>FRAME<div style='height:2000px'></div></div><div style='height:2000px'></div>",
        0,
    ),
    (
        "right of the window",
        "<div style='width:6000px;padding-left:3000px'>FRAME</div>",
        0,
    ),
    (
        "under a fixed header",
        "<div style='position:fixed;top:0;left:0;right:0;height:250px;background:#fff;z-index:9'></div>\
            <div style='height:2000px'></div>FRAME<div style='height:3000px'></div>",
        1980,
    ),
];

/// `/` is empty, `/nest?a,b` holds an iframe on `a`, 1,000 px down, which
/// holds one on `b`, and every other page is [`FORM`].
async fn fixture() -> HttpFixture {
    HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        Response::html(&match request.target.strip_prefix("/nest?") {
            Some(rest) => format!(
                "<body style='margin:0'><div style='height:1000px'></div>{}<div style='height:1000px'></div>",
                iframe(port, rest)
            ),
            None if request.target == "/" => String::new(),
            None => FORM.to_owned(),
        })
    })
    .await
}

fn iframe(port: &str, hosts: &str) -> String {
    let (host, path) = match hosts.split_once(',') {
        Some((host, rest)) => (host, format!("nest?{rest}")),
        None => (hosts, "form".to_owned()),
    };
    format!("<iframe src='http://{host}:{port}/{path}' style='width:400px;height:200px'></iframe>")
}

/// A page that shows none of its iframe, and the innermost frame it holds.
async fn open(
    browser: &Browser,
    fixture: &HttpFixture,
    (_, layout, start): (&str, &str, u32),
    hosts: &str,
) -> (Page, FrameId) {
    let port = fixture.port();
    let page = browser
        .new_page(&format!("http://a.test:{port}/"))
        .await
        .unwrap();
    let html = layout.replace("FRAME", &iframe(port, hosts));
    page.eval_fn::<()>(
        "(html, start) => { document.body.innerHTML = html; scrollTo(0, start); window.scrolls = 0; addEventListener('scroll', () => scrolls++, true) }",
        &[html.into(), start.into()],
    )
    .discard()
    .await
    .unwrap();
    let host = hosts.rsplit(',').next().unwrap();
    let find = async {
        loop {
            for frame in page.frames().await.unwrap_or_default() {
                let shown = page
                    .eval::<String>("document.querySelector('#host')?.textContent ?? ''")
                    .frame(Frame::Id(frame.info.id.clone()))
                    .await;
                if shown.is_ok_and(|shown| shown == host) {
                    return frame.info.id.clone();
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let id = tokio::time::timeout(Duration::from_secs(20), find)
        .await
        .unwrap_or_else(|_| panic!("no frame on {hosts}"));
    (page, id)
}

fn count(frame: &FrameId, count: u32) -> Expectation {
    Expectation::text(
        LocatorSpec::css("#n").in_frame(frame.clone()),
        count.to_string(),
    )
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn clicks_reach_iframes_the_page_does_not_show() {
    let fixture = fixture().await;
    // Only the way into an iframe differs between the modes, not the layouts.
    for (launch, layouts) in support::site_isolated_modes()
        .into_iter()
        .zip([&LAYOUTS[..], &LAYOUTS[..1]])
    {
        let browser = launch.await.unwrap();
        let nested = ["a.test,a.test", "b.test,c.test", "b.test,a.test"];
        let cases = layouts
            .iter()
            .flat_map(|layout| [(layout, "a.test"), (layout, "b.test")])
            .chain(nested.map(|hosts| (&LAYOUTS[0], hosts)));
        for (layout, hosts) in cases {
            let (page, id) = open(&browser, &fixture, *layout, hosts).await;
            let button = page.locator("#go").in_frame(id.clone());
            button
                .click()
                .expect(count(&id, 1))
                .await
                .unwrap_or_else(|error| panic!("{hosts} {}: {error}", layout.0));
            browser.close_tab(page.target_id()).await.unwrap();
        }
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn every_pointer_action_reaches_an_iframe_below_the_fold() {
    let fixture = fixture().await;
    let to_top = "scrollTo(0, 0)";
    for launch in support::site_isolated_modes() {
        let browser = launch.await.unwrap();
        for host in ["a.test", "b.test"] {
            let (page, id) = open(&browser, &fixture, LAYOUTS[0], host).await;
            let locator = |css: &str| page.locator(css).in_frame(id.clone());

            let name = locator("#name");
            name.fill("new").human().await.unwrap();
            assert_eq!(name.element().await.unwrap().value().await.unwrap(), "new");

            page.eval(to_top).discard().await.unwrap();
            locator("#go").hover().await.unwrap();

            // A pinned element gets one attempt.
            page.eval(to_top).discard().await.unwrap();
            let pinned = locator("#go").element().await.unwrap();
            pinned.click().expect(count(&id, 1)).await.unwrap();

            // Its own document cannot scroll to it, only the ones around it.
            page.eval(to_top).discard().await.unwrap();
            let fixed = locator("#fixed");
            fixed.click().expect(count(&id, 2)).await.unwrap();

            page.eval(to_top).discard().await.unwrap();
            locator("#grip").drag(20.0, 0.0).await.unwrap();
            let held = locator("#grip").element().await.unwrap();
            assert_eq!(
                held.get_attribute("data-held").await.unwrap().as_deref(),
                Some("1")
            );

            // In view already: nothing scrolls.
            page.eval("scrolls = 0").discard().await.unwrap();
            locator("#go").click().expect(count(&id, 3)).await.unwrap();
            assert_eq!(page.eval::<u32>("scrolls").await.unwrap(), 0);

            // Scrolling cannot help against a cover, so the click is not sent.
            page.eval("document.body.insertAdjacentHTML('beforeend', '<div style=\"position:fixed;inset:0;z-index:9\"></div>')")
                .discard()
                .await
                .unwrap();
            let covered = locator("#go").click().timeout(Duration::from_secs(2));
            let error = covered.await.unwrap_err();
            assert_eq!(error.code(), ErrorCode::ActionTimeout);
            page.wait_until(count(&id, 3)).await.unwrap();
            browser.close_tab(page.target_id()).await.unwrap();
        }
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_human_click_out_of_the_wheels_reach_turns_a_few_notches_and_jumps() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML = `<div style='height:60000px'></div><button id=low style='position:absolute' onclick='n.textContent++'>Low</button><b id=n>0</b>`; window.wheels = 0; window.stood = 0; let turned = 0; addEventListener('wheel', () => { wheels++; turned ||= performance.now() }); addEventListener('scroll', () => { if (turned) stood = Math.max(stood, performance.now() - turned); turned = 0 })")
        .discard()
        .await
        .unwrap();
    // A notch moves 40 to 120 px, so 60 of them reach 2,400 px at least and
    // 7,200 at most.
    for (top, near) in [(2300, true), (40_000, false)] {
        page.eval(&format!(
            "scrollTo(0, 0); low.style.top = '{top}px'; wheels = 0; n.textContent = 0"
        ))
        .discard()
        .await
        .unwrap();
        let click = page.locator("#low").click().human();
        click.expect(Expectation::text("#n", "1")).await.unwrap();
        let wheels: u32 = page.eval("wheels").await.unwrap();
        // A host that stands still for longer than the wheel waits for the
        // first notch gets the jump.
        let stood: f64 = page.eval("stood").await.unwrap();
        if near {
            assert!(
                wheels > 6 || stood > 400.0,
                "{wheels} notches for {top} px, drawn after {stood} ms"
            );
        } else {
            assert!((1..=6).contains(&wheels), "{wheels} notches for {top} px");
        }
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_human_click_keeps_turning_the_wheel_on_a_page_that_draws_slowly() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML = `<div style='height:9000px'></div><button id=low style='position:absolute;top:2300px' onclick='n.textContent++'>Low</button><b id=n>0</b>`; window.wheels = 0; addEventListener('wheel', () => wheels++); (function slow() { const end = performance.now() + 150; while (performance.now() < end); requestAnimationFrame(slow) })()")
        .discard()
        .await
        .unwrap();
    let click = page.locator("#low").click().human();
    click.expect(Expectation::text("#n", "1")).await.unwrap();
    let wheels: u32 = page.eval("wheels").await.unwrap();
    assert!(wheels > 6, "{wheels} notches");
    browser.close().await.unwrap();
}

/// The page stops for longer than a few looks take, half-way there.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_human_click_waits_for_a_page_that_stops_scrolling_for_a_while() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    // The third notch takes a second to scroll the page.
    page.eval("document.body.innerHTML = `<div style='height:9000px'></div><button id=low style='position:absolute;top:2300px' onclick='n.textContent++'>Low</button><b id=n>0</b>`; window.wheels = 0; addEventListener('wheel', e => { if (++wheels !== 3) return; e.preventDefault(); setTimeout(() => scrollBy(0, e.deltaY), 1000) }, {passive: false})")
        .discard()
        .await
        .unwrap();
    let click = page.locator("#low").click().human();
    click.expect(Expectation::text("#n", "1")).await.unwrap();
    let wheels: u32 = page.eval("wheels").await.unwrap();
    assert!(wheels > 6, "{wheels} notches");
    browser.close().await.unwrap();
}
