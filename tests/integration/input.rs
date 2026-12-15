use crate::support;
use eoka::{Expectation, LocatorSpec};
use std::time::Duration;

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_click_element() {
    let browser = support::pinned(|_| {})
        .await
        .expect("Failed to launch browser");
    let page = browser
        .new_page("about:blank")
        .await
        .expect("Failed to create page");

    page.goto(
        r#"data:text/html,
        <button id="btn" onclick="this.textContent = 'Clicked!'">Click Me</button>
    "#,
    )
    .await
    .expect("Failed to navigate");

    // Click the button
    page.locator("#btn")
        .click()
        .expect(Expectation::Text {
            target: LocatorSpec::css("#btn"),
            value: "Clicked!".into(),
            matching: eoka::TextMatch::Exact,
        })
        .await
        .expect("Failed to click");

    // Check that the button text changed
    let content = page.content().await.expect("Failed to get content");
    assert!(content.contains("Clicked!"));

    browser.close().await.expect("Failed to close browser");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_hover() {
    let browser = support::pinned(|_| {})
        .await
        .expect("Failed to launch browser");
    let page = browser
        .new_page("about:blank")
        .await
        .expect("Failed to create page");

    // Simpler data URI without newlines
    page.goto("data:text/html,<div id='target' style='width:100px;height:100px;background:blue'></div><script>window.hovered=false;document.getElementById('target').onmouseenter=()=>{window.hovered=true};</script>")
        .await
        .expect("Failed to navigate");

    // Hover over the element
    page.locator("#target")
        .hover()
        .await
        .expect("Failed to hover");

    // Check that hover was triggered
    let hovered: bool = page
        .eval("window.hovered")
        .await
        .expect("Failed to evaluate");
    assert!(hovered);

    browser.close().await.expect("Failed to close browser");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_press_key() {
    let browser = support::pinned(|_| {})
        .await
        .expect("Failed to launch browser");
    let page = browser
        .new_page("about:blank")
        .await
        .expect("Failed to create page");

    page.goto(
        r#"data:text/html,
        <input type="text" id="input" autofocus><p id="result"></p>
        <script>
            window.lastKey = '';
            document.getElementById('input').addEventListener('keydown', (e) => {
                window.lastKey = e.key; document.getElementById('result').textContent=e.key;
            });
        </script>
    "#,
    )
    .await
    .expect("Failed to navigate");

    // Wait for autofocus
    page.wait_until(Expectation::focused("#input"))
        .timeout(Duration::from_secs(5))
        .await
        .expect("autofocus");

    // Press Enter
    page.act(eoka::Action::press_key("Enter"))
        .expect(Expectation::Text {
            target: LocatorSpec::css("#result"),
            value: "Enter".into(),
            matching: eoka::TextMatch::Exact,
        })
        .await
        .expect("Failed to press key");

    let key: String = page
        .eval("window.lastKey")
        .await
        .expect("Failed to evaluate");
    assert_eq!(key, "Enter");

    // Press Tab
    page.act(eoka::Action::press_key("Tab"))
        .expect(Expectation::Text {
            target: LocatorSpec::css("#result"),
            value: "Tab".into(),
            matching: eoka::TextMatch::Exact,
        })
        .await
        .expect("Failed to press tab");

    let key: String = page
        .eval("window.lastKey")
        .await
        .expect("Failed to evaluate");
    assert_eq!(key, "Tab");

    browser.close().await.expect("Failed to close browser");
}

/// A real mouse reports about every 8ms, faster than a 60 Hz frame. Moves
/// sent one frame apart (waiting for each reply) arrive at the frame rate.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn human_pointer_moves_arrive_faster_than_frames() {
    // `getCoalescedEvents` needs a secure context: a localhost page, not data:.
    let fixture = crate::support::HttpFixture::start(|_| async {
        crate::support::Response::html(
            "<div id=far style='position:absolute;left:700px;top:500px;width:40px;height:40px'></div>\
             <script>window.moves=[];addEventListener('pointermove',e=>{for(const c of e.getCoalescedEvents())moves.push(c.timeStamp)})</script>",
        )
    })
    .await;
    let browser = support::pinned(|_| {})
        .await
        .expect("Failed to launch browser");
    let page = browser
        .new_page(&fixture.url)
        .await
        .expect("Failed to create page");

    page.locator("#far")
        .hover()
        .human()
        .await
        .expect("Failed to hover");

    // Every move Chrome received, coalesced or not, with its own time.
    let moves: Vec<f64> = page.eval("window.moves").await.expect("Failed to evaluate");
    assert!(moves.len() > 20, "{} moves", moves.len());
    let span = moves[moves.len() - 1] - moves[0];
    let per_second = (moves.len() - 1) as f64 / span * 1000.0;
    assert!(
        per_second > 80.0,
        "{per_second:.0} moves/s over {span:.0}ms"
    );

    browser.close().await.expect("Failed to close browser");
}
