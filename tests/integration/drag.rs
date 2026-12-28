use crate::support;
use base64::{engine::general_purpose::STANDARD, Engine};
use eoka::{Browser, Page};
use serde_json::Value;

const PAGE: &str = r#"<!doctype html><html><body style="margin:0">
<div id="track" style="position:absolute;left:100px;top:100px;width:400px;height:40px;background:#eee">
  <div id="handle" style="position:absolute;left:0;top:0;width:40px;height:40px;background:#888"></div>
</div>
<script>
window.__log = [];
document.addEventListener('mouseup',()=>document.getElementById('result').textContent='done');
for (const t of ['mousedown','mousemove','mouseup']) {
  document.addEventListener(t, e => window.__log.push({t, x: e.clientX, y: e.clientY, b: e.buttons}), true);
}
window.__pointerLog=[];
for (const t of ['pointerdown','pointermove','pointerup']) {
  document.addEventListener(t,e=>window.__pointerLog.push({t,mx:e.movementX,button:e.button,buttons:e.buttons,pressure:e.pressure,trusted:e.isTrusted,focus:document.hasFocus(),visibility:document.visibilityState}),true);
}
</script><p id="result">pending</p></body></html>"#;

async fn fixture(browser: &Browser) -> Page {
    browser
        .new_page(&format!("data:text/html;base64,{}", STANDARD.encode(PAGE)))
        .await
        .unwrap()
}

// It ran 10% past its end and came back: a carousel that goes by the last
// movement took a swipe to the left for one to the right.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn drag_moves_on_to_its_end_and_never_turns_back() {
    let browser = support::pinned(|_| {}).await.unwrap();
    let page = fixture(&browser).await;
    let at = page
        .locator("#handle")
        .element()
        .await
        .unwrap()
        .center()
        .await
        .unwrap();
    for dx in [150.0, -110.0] {
        page.eval("window.__log=[];document.getElementById('result').textContent='pending'")
            .discard()
            .await
            .unwrap();
        page.locator("#handle")
            .drag(dx, 0.0)
            .expect(eoka::Expectation::text("#result", "done"))
            .await
            .unwrap();
        let log: Vec<Value> = page.eval("window.__log").await.unwrap();
        let down = log.iter().position(|e| e["t"] == "mousedown").unwrap();
        let up = log.iter().rposition(|e| e["t"] == "mouseup").unwrap();
        assert!(down < up);
        assert_eq!(log[down]["b"], 1);
        assert_eq!(log[up]["b"], 0);
        assert_eq!(log[up]["x"].as_f64(), Some(at.0 + dx));
        let moves = &log[down + 1..up];
        assert!(moves.len() >= 10, "{moves:?}");
        let mut last = at.0;
        for step in moves {
            let x = step["x"].as_f64().unwrap();
            assert_eq!(step["b"], 1, "move without the button held: {step}");
            assert!((x - last) * dx > 0.0, "stood still or turned back: {log:?}");
            last = x;
        }
        assert_eq!(last, at.0 + dx);
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires headed Chrome and DISPLAY"]
async fn native_pointer_event_semantics() {
    let browser = support::pinned(|config| {
        config.launch.headless = false;
        config.mode = eoka::Mode::Plain;
    })
    .await
    .unwrap();
    let page = fixture(&browser).await;
    eoka::stealth::Human::new(&page)
        .drag_horizontal_by(120.0, 120.0, 150.0)
        .await
        .unwrap();
    let events: Vec<Value> = page.eval("window.__pointerLog").no_await().await.unwrap();
    browser.close().await.unwrap();
    assert!(events
        .iter()
        .all(|e| e["trusted"] == true && e["visibility"] == "visible" && e["focus"] == true));
    assert!(events
        .iter()
        .all(|e| e["pressure"] == if e["buttons"] == 0 { 0.0 } else { 0.5 }));
    let moves: Vec<_> = events
        .iter()
        .filter(|e| e["t"] == "pointermove" && e["buttons"] == 1)
        .collect();
    assert!(!moves.is_empty());
    assert!(moves.iter().all(|e| e["button"] == -1));
    assert!(moves
        .iter()
        .any(|e| e["mx"].as_f64().is_some_and(|x| x > 0.0)));
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn horizontal_drag_stays_on_track_without_reversal() {
    let browser = support::pinned(|_| {}).await.unwrap();
    let page = fixture(&browser).await;
    for (start, dx) in [(120.0, 150.0), (300.0, -150.0)] {
        page.eval("window.__log=[]")
            .no_await()
            .discard()
            .await
            .unwrap();
        eoka::stealth::Human::new(&page)
            .drag_horizontal_by(start, 120.0, dx)
            .await
            .unwrap();
        let log: Vec<Value> = page.eval("window.__log").no_await().await.unwrap();
        let down = log.iter().position(|e| e["t"] == "mousedown").unwrap();
        let up = log.iter().position(|e| e["t"] == "mouseup").unwrap();
        let mut last_x = start;
        for event in &log[down + 1..up] {
            let x = event["x"].as_f64().unwrap();
            assert!((x - last_x) * dx.signum() >= 0.0);
            assert!((x - start).abs() <= dx.abs());
            assert_eq!(event["y"].as_f64(), Some(120.0));
            assert_eq!(event["b"].as_u64(), Some(1));
            last_x = x;
        }
        assert!((log[up]["x"].as_f64().unwrap() - (start + dx)).abs() < 1.0);
    }
    browser.close().await.unwrap();
}
