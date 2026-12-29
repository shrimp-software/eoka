//! Number fields: Chrome takes a wheel notch over a focused one as a step of
//! its value, and a press on the arrows at its end as another.

use crate::support::{self, HttpFixture, Response};
use eoka::{stealth::Human, Expectation, Frame, FrameId, LocatorSpec, Page};
use std::time::Duration;

const FAR: &str =
    "<div style='height:1900px'></div><button id=go onclick='this.nextElementSibling.textContent++'>Order</button><b id=n>0</b><div style='height:900px'></div>";

/// A page, and whether the wheel can do all the scrolling to its button.
/// `FIELD` is the number field and `FAR` the button, out of view.
const LAYOUTS: [(&str, &str, bool); 12] = [
    ("in a form", "<p>Order</p>FIELD FAR", true),
    ("wide", "<style>#q{width:100%;box-sizing:border-box;height:60px}</style>FIELD FAR", true),
    ("wide, at the top edge", "<style>#q{width:100vw;height:60px;margin:0;border:0}</style>FIELD FAR", true),
    (
        "in a fixed bar",
        "<div style='position:fixed;top:60px;left:0;right:0'><style>#q{width:98vw}</style>FIELD</div>FAR",
        true,
    ),
    (
        "in a sticky bar",
        "<p>Order</p><div style='position:sticky;top:0'>FIELD</div>FAR",
        true,
    ),
    (
        "as large as the window",
        "<style>body{margin:0}#q{width:100vw;height:100vh;box-sizing:border-box;border:0}</style>FIELD FAR",
        false,
    ),
    (
        "in a box, with the button outside",
        "<div id=box style='height:120px;width:300px;overflow:auto'>FIELD<div style='height:900px'></div></div>FAR",
        true,
    ),
    (
        "in a dialog that scrolls",
        "<body style='overflow:hidden'><div style='height:3000px'></div><dialog open style='position:fixed;inset:20px;overflow:auto;width:400px;height:80vh;max-height:none;margin:0'>FIELD FAR</dialog>",
        true,
    ),
    (
        "in an open shadow root",
        "<x-field><template shadowrootmode=open>FIELD</template></x-field>FAR",
        true,
    ),
    (
        "in a closed shadow root",
        "<x-field><template shadowrootmode=closed>FIELD</template></x-field>FAR",
        true,
    ),
    (
        "in a closed shadow root with the button",
        "<x-app><template shadowrootmode=closed>FIELD FAR</template></x-app>",
        true,
    ),
    (
        "that the page counts itself",
        "<input id=q role=spinbutton onwheel='event.preventDefault();value-=Math.sign(event.deltaY)'>FAR",
        true,
    ),
];

const FIELD: &str = "<input id=q type=number value=1>";

const WATCH: &str =
    "<script>wheels = 0; addEventListener('wheel', () => wheels++, { capture: true, passive: true })</script>";

fn page_of(layout: &str) -> String {
    let body = layout.replace("FIELD", FIELD).replace("FAR", FAR);
    format!("<!doctype html>{WATCH}{body}")
}

async fn show(page: &Page, html: &str) {
    page.eval_fn::<()>(
        "html => { document.open(); document.write(html); document.close() }",
        &[html.into()],
    )
    .discard()
    .await
    .unwrap();
}

async fn value(page: &Page) -> String {
    page.locator("#q")
        .element()
        .await
        .unwrap()
        .value()
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_scroll_to_the_next_target_keeps_the_number_just_filled() {
    let fixture = HttpFixture::start(|request| async move {
        let at: usize = request.target.trim_start_matches('/').parse().unwrap_or(0);
        Response::html(&page_of(LAYOUTS[at].1))
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    for (at, (name, _, by_wheel)) in LAYOUTS.iter().enumerate() {
        page.goto(format!("{}/{at}", fixture.url.trim_end_matches('/')))
            .await
            .unwrap();
        page.locator("#q").fill("30").await.unwrap();
        let click = page.locator("#go").click();
        click
            .expect(Expectation::text("#n", "1"))
            .await
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(value(&page).await, "30", "{name}");
        let wheels: u32 = page.eval("wheels").await.unwrap();
        // A few notches turn over the wrong thing before a script takes over.
        assert_eq!(wheels > 6, *by_wheel, "{name}: {wheels} notches");

        if at > 1 {
            continue;
        }
        // Back up, from a pointer that is not over the field.
        let click = page.locator("#q").click();
        click.expect(Expectation::focused("#q")).await.unwrap();
        assert_eq!(value(&page).await, "30", "{name}, back up");
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_focused_number_that_a_scroll_brings_under_the_pointer_keeps_its_value() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let field = "<input id=q type=number value=30 style='position:absolute;top:300px;left:100px;height:180px;width:200px'>";
    show(&page, &format!("{WATCH}{field}{FAR}")).await;
    page.mouse().move_to(150.0, 120.0).await.unwrap();
    page.eval("q.focus()").discard().await.unwrap();
    let click = page.locator("#go").click();
    click.expect(Expectation::text("#n", "1")).await.unwrap();
    assert_eq!(value(&page).await, "30");
    assert!(page.eval::<u32>("wheels").await.unwrap() > 6);
    browser.close().await.unwrap();
}

/// The iframe of `page` that holds the field, once it has loaded.
async fn field_frame(page: &Page) -> FrameId {
    let find = async {
        loop {
            for frame in page.frames().await.unwrap_or_default() {
                let id = frame.info.id;
                let has = page
                    .eval::<bool>("!!document.querySelector('#q')")
                    .frame(Frame::Id(id.clone()))
                    .await;
                if has.is_ok_and(|has| has) {
                    return id;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), find)
        .await
        .unwrap()
}

/// `/HOST` holds an iframe of that host's `/field`.
async fn frames() -> HttpFixture {
    HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        Response::html(&match request.target.trim_start_matches('/') {
            "field" => format!("{FIELD}<div style='height:2000px'></div>"),
            host => format!(
                "{WATCH}<iframe src='http://{host}:{port}/field' style='width:300px;height:150px'></iframe>{FAR}"
            ),
        })
    })
    .await
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_scroll_of_the_page_keeps_a_number_in_an_iframe() {
    let fixture = frames().await;
    let browser = support::site_isolated_browser().await;
    for host in ["a.test", "b.test"] {
        let url = format!("http://a.test:{}/{host}", fixture.port());
        let page = browser.new_page(&url).await.unwrap();
        let frame = field_frame(&page).await;
        let field = page.locator("#q").in_frame(frame.clone());
        field.fill("30").await.unwrap();
        let click = page.locator("#go").click();
        click.expect(Expectation::text("#n", "1")).await.unwrap();
        let field = field.element().await.unwrap();
        assert_eq!(field.value().await.unwrap(), "30", "{host}");
        let wheels: u32 = page.eval("wheels").await.unwrap();
        if wheels <= 6 {
            let page_at: serde_json::Value = page
                .eval("[scrollY, innerHeight, go.getBoundingClientRect().top, document.activeElement.localName]")
                .await
                .unwrap();
            let frame_at: serde_json::Value = page
                .eval("[scrollY, document.activeElement.id, q.matches(':hover')]")
                .frame(Frame::Id(frame))
                .await
                .unwrap();
            panic!("{host}: {wheels} notches, page {page_at}, frame {frame_at}");
        }
    }
    browser.close().await.unwrap();
}

/// Waits until `script` is true: a page draws its scroll a little later.
async fn scrolled(page: &Page, script: &str) {
    let seen = async {
        while !page.eval::<bool>(script).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), seen)
        .await
        .unwrap_or_else(|_| panic!("{script}"));
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_explicit_scroll_moves_the_page_and_not_the_number() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let human = Human::new(&page);
    // The box scrolls first, as it would from any other place in it.
    for (at, seen) in [(0, "scrollY > 0"), (6, "box.scrollTop > 0")] {
        show(&page, &page_of(LAYOUTS[at].1)).await;
        page.locator("#q").fill("30").await.unwrap();
        human.scroll(360.0).await.unwrap();
        scrolled(&page, seen).await;
        assert_eq!(value(&page).await, "30", "{}", LAYOUTS[at].0);
    }

    // A drag scrolls by script. In a tab of its own, where no late notch of the
    // scrolls above is counted.
    let page = browser.new_blank_page().await.unwrap();
    show(&page, &page_of(LAYOUTS[0].1)).await;
    page.locator("#q").fill("30").await.unwrap();
    page.locator("#go").drag(20.0, 0.0).await.unwrap();
    assert_eq!(page.eval::<u32>("wheels").await.unwrap(), 0);
    assert_eq!(value(&page).await, "30");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_explicit_scroll_over_a_same_site_iframe_scrolls_that_iframe() {
    let fixture = frames().await;
    let browser = support::site_isolated_browser().await;
    let url = format!("http://a.test:{}/a.test", fixture.port());
    let page = browser.new_page(&url).await.unwrap();
    let field = page.locator("#q").in_frame(field_frame(&page).await);
    field.fill("30").await.unwrap();
    Human::new(&page).scroll(240.0).await.unwrap();
    scrolled(
        &page,
        "document.querySelector('iframe').contentWindow.scrollY > 0",
    )
    .await;
    assert_eq!(field.element().await.unwrap().value().await.unwrap(), "30");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_press_on_a_number_field_misses_its_arrows() {
    let styles = [
        "",
        "width:20px",
        "width:30px",
        "width:45px",
        "width:60px",
        "width:300px",
        "width:45px;direction:rtl",
        "width:45px;text-align:right",
        "width:60px;padding:4px 10px",
        "width:45px;appearance:textfield",
        "width:45px;zoom:2",
        "width:45px;scale:1.7",
        "width:30px;height:45px;writing-mode:vertical-rl",
        "width:30px;height:45px;writing-mode:vertical-rl;direction:rtl",
        "width:30px;height:45px;writing-mode:sideways-lr",
    ];
    let browsers = [
        support::browser().await,
        support::launch(|c| c.mode = eoka::Mode::Plain).await,
    ];
    for browser in browsers {
        let page = browser.new_blank_page().await.unwrap();
        let field = |(at, style)| format!("<p><input type=number id=q{at} style='{style}'></p>");
        let fields: String = styles.iter().enumerate().map(field).collect();
        // Twice: a human press aims at another point each time.
        for _ in 0..2 {
            show(&page, &fields).await;
            for (at, style) in styles.iter().enumerate() {
                let id = LocatorSpec::css(format!("#q{at}"));
                let click = page.locator(id.clone()).click();
                click.expect(Expectation::focused(id)).await.unwrap();
                // An empty field steps to a number when an arrow is pressed.
                let left: String = page.eval(&format!("q{at}.value")).await.unwrap();
                assert_eq!(left, "", "{style:?}");
            }
        }
        page.locator("#q3").fill("30").human().await.unwrap();
        assert_eq!(page.eval::<String>("q3.value").await.unwrap(), "30");
        // Something covers the start of the field.
        show(&page, "<div style='position:relative;margin:60px'><input type=number id=q style='width:90px'><b style='position:absolute;left:0;top:0;width:36px;height:30px;background:#ccc'>EUR</b></div>")
            .await;
        let click = page.locator("#q").click();
        click.expect(Expectation::focused("#q")).await.unwrap();
        assert_eq!(value(&page).await, "");
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_scroll_with_no_number_in_the_way_moves_the_pointer_no_more_than_before() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let watch = "<script>at = []; addEventListener('wheel', e => at.push([e.clientX, e.clientY])); addEventListener('mousemove', e => last = [e.clientX, e.clientY])</script>";
    for field in [
        "<input id=q>",
        "<input id=q type=date>",
        "<input type=number value=1><textarea id=q></textarea>",
    ] {
        show(&page, &format!("{watch}{field}{FAR}")).await;
        page.locator("#q").click().await.unwrap();
        let pointer: [f64; 2] = page.eval("last").await.unwrap();
        page.eval("at = []").discard().await.unwrap();
        page.locator("#go").click().await.unwrap();
        let wheels: Vec<[f64; 2]> = page.eval("at").await.unwrap();
        assert!(!wheels.is_empty());
        assert!(
            wheels.iter().all(|at| *at == pointer),
            "{field}: {pointer:?} {wheels:?}"
        );
    }
    browser.close().await.unwrap();
}
