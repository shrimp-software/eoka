//! Scrolling with the wheel past boxes and frames that scroll themselves.
//! Each notch goes to whatever is under the pointer by then.
use crate::support::{self, HttpFixture, Response};
use eoka::Expectation;

const BOX: &str = "<div class=box style='height:260px;overflow:auto'><div style='height:1500px'>terms</div></div>";

const THINGS: [(&str, &str); 4] = [
    ("a wide box", BOX),
    ("a narrow box", "<div style='width:400px'>BOX</div>"),
    (
        "a frame of the same site",
        "<iframe src='//a.test:PORT/frame' style='width:100%;height:260px'></iframe>",
    ),
    // Only a notch that moved nothing tells that such a frame scrolls.
    (
        "a frame of another site",
        "<iframe src='//b.test:PORT/frame' style='width:100%;height:260px'></iframe>",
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
                    "<!doctype html><script>at=step=0;addEventListener('scroll',()=>{{\
                     step=Math.max(step,scrollY-at);at=scrollY}})</script><div style='height:300px'>top</div>\
                     {thing}<div style='height:900px'>text</div>{thing}<div style='height:1500px'>\
                     text</div><button onclick='n.textContent++'>Order</button><b id=n>0</b>\
                     <div style='height:900px'></div>"
                )
            },
        ))
    })
    .await;
    let browser = support::site_isolated_browser().await;
    for (at, (name, _)) in THINGS.iter().enumerate() {
        let url = format!("http://a.test:{}/{at}", fixture.port());
        let page = browser.new_page(&url).await.unwrap();
        // The first notch brings the first of them under the pointer.
        page.mouse().move_to(200.0, 280.0).await.unwrap();
        let click = page.locator("role:button:Order").click();
        click.expect(Expectation::text("#n", "1")).await.unwrap();
        let scrolled: u32 = page
            .eval(
                "[...document.querySelectorAll('.box')].map(box => box.scrollTop)\
                 .concat([...document.querySelectorAll('iframe')]\
                 .map(frame => frame.contentWindow.scrollY)).reduce((a, b) => a + b, 0)",
            )
            .await
            .unwrap_or(0);
        assert_eq!(scrolled, 0, "{name} was scrolled");
        // A script would go the whole way at once, more than 2000 px.
        let step: f64 = page.eval("step").await.unwrap();
        assert!(step > 0.0 && step < 1000.0, "{name}: jumped {step} px");
    }
    browser.close().await.unwrap();
}
