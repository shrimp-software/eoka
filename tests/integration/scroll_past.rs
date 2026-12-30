//! Scrolling with the wheel past boxes and frames that scroll themselves.
//! Each notch goes to whatever is under the pointer by then.
use crate::support::{self, HttpFixture, Response};
use eoka::Expectation;

const BOX: &str = "<div class=box style='height:260px;overflow:auto'><div style='height:1500px'>terms</div></div>";

/// What lies on the way, and how many notches it may take.
const THINGS: [(&str, &str, u32); 5] = [
    ("nothing", "<div style='height:260px'></div>", 0),
    ("a wide box", BOX, 0),
    ("a narrow box", "<div style='width:400px'>BOX</div>", 0),
    (
        "a frame of the same site",
        "<iframe src='//a.test:PORT/frame' style='width:100%;height:260px'></iframe>",
        0,
    ),
    // Only a notch that moved nothing tells that such a frame scrolls.
    (
        "a frame of another site",
        "<iframe src='//b.test:PORT/frame' style='width:100%;height:260px'></iframe>",
        1,
    ),
];

#[tokio::test]
#[ignore = "requires Chrome"]
async fn boxes_on_the_way_to_a_target_are_scrolled_past() {
    let fixture = HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        let target = request.target.trim_start_matches('/');
        Response::html(&target.parse::<usize>().map_or_else(
            |_| "<!doctype html><div style='height:1500px'>frame</div>".to_owned(),
            |at| {
                let thing = THINGS[at].1.replace("BOX", BOX).replace("PORT", port);
                format!(
                    "<!doctype html><script>wheels=0;addEventListener('wheel',()=>wheels++,\
                     {{capture:true,passive:true}})</script><div style='height:300px'>top</div>\
                     {thing}<div style='height:900px'>text</div>{thing}<div style='height:1500px'>\
                     text</div><button onclick='n.textContent++'>Order</button><b id=n>0</b>\
                     <div style='height:900px'></div>"
                )
            },
        ))
    })
    .await;
    let browser = support::site_isolated_browser().await;
    let mut plain = 0;
    for (at, (name, _, lost)) in THINGS.iter().enumerate() {
        let url = format!("http://a.test:{}/{at}", fixture.port());
        let page = browser.new_page(&url).await.unwrap();
        // The first notch brings the first of them under the pointer.
        page.mouse().move_to(200.0, 280.0).await.unwrap();
        let click = page.locator("role:button:Order").click();
        click.expect(Expectation::text("#n", "1")).await.unwrap();
        let wheels: u32 = page.eval("wheels").await.unwrap();
        if at == 0 {
            plain = wheels;
        }
        // Each wide one on the way may take its notches.
        assert!(
            wheels + 2 * lost >= plain.saturating_sub(1) && wheels > 6,
            "{name}: {wheels} of {plain} notches"
        );
        let scrolled: u32 = page
            .eval(
                "[...document.querySelectorAll('.box')].map(box => box.scrollTop)\
                 .concat([...document.querySelectorAll('iframe')]\
                 .map(frame => frame.contentWindow.scrollY)).reduce((a, b) => a + b, 0)",
            )
            .await
            .unwrap_or(0);
        assert_eq!(scrolled, 0, "{name} was scrolled");
    }
    browser.close().await.unwrap();
}
