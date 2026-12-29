use crate::support;
use eoka::Expectation;
use std::time::Duration;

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
            document.getElementById('input').addEventListener('keydown', (e) => {
                document.getElementById('result').textContent=e.key;
            });
        </script>
    "#,
    )
    .await
    .expect("Failed to navigate");

    page.wait_until(Expectation::focused("#input"))
        .timeout(Duration::from_secs(5))
        .await
        .expect("autofocus");

    page.act(eoka::Action::press_key("Enter"))
        .expect(Expectation::text("#result", "Enter"))
        .await
        .expect("Failed to press key");

    page.act(eoka::Action::press_key("Tab"))
        .expect(Expectation::text("#result", "Tab"))
        .await
        .expect("Failed to press tab");

    browser.close().await.expect("Failed to close browser");
}

/// A real mouse reports about every 8ms, faster than a 60 Hz frame. Moves
/// sent one frame apart (waiting for each reply) arrive at the frame rate.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn human_pointer_moves_arrive_faster_than_frames() {
    // `getCoalescedEvents` needs a secure context: a localhost page, not data:.
    let fixture = crate::support::HttpFixture::html(
        "<div id=near style='position:absolute;left:0;top:0;width:20px;height:20px'></div>\
             <div id=far style='position:absolute;left:700px;top:500px;width:40px;height:40px'></div>\
             <script>window.moves=[];addEventListener('pointermove',e=>{for(const c of e.getCoalescedEvents())moves.push(c.timeStamp)})</script>",
    )
    .await;
    let browser = support::pinned(|_| {})
        .await
        .expect("Failed to launch browser");
    let page = browser
        .new_page(&fixture.url)
        .await
        .expect("Failed to create page");

    // The first path of a page starts at a random point, perhaps close to its
    // end, where few moves are left to count.
    page.locator("#near")
        .hover()
        .await
        .expect("Failed to hover");
    page.eval("moves.length = 0").discard().await.unwrap();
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
