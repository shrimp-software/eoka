use crate::support;
use eoka::{
    stealth::{Human, HumanSpeed},
    Browser, MouseButton, Page,
};

async fn open(url: &str) -> (Browser, Page) {
    let browser = support::pinned(|_| {}).await.unwrap();
    let page = browser.new_page("about:blank").await.unwrap();
    page.goto(url).await.unwrap();
    (browser, page)
}

async fn center(page: &Page) -> (f64, f64) {
    let target = page.locator("#target").element().await.unwrap();
    target.center().await.unwrap()
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_held_input_and_release_all() {
    let (browser, page) = open(r"data:text/html,<input id='input'><div id='target' style='width:120px;height:120px'></div><script>window.events=[];const target=document.getElementById('target');for(const type of ['mousedown','mousemove','mouseup'])target.addEventListener(type,e=>window.events.push(`${type}:${e.buttons}`));const input=document.getElementById('input');for(const type of ['keydown','keyup'])input.addEventListener(type,e=>window.events.push(`${type}:${e.key}:${e.shiftKey}`));input.focus()</script>").await;

    let (x, y) = center(&page).await;
    page.mouse().move_to(x, y).await.expect("Failed to move");
    page.mouse()
        .down(x, y, MouseButton::Left)
        .await
        .expect("Failed to press mouse");
    page.mouse()
        .move_to(x + 20.0, y)
        .await
        .expect("Failed to drag");
    page.mouse()
        .up(x + 20.0, y, MouseButton::Left)
        .await
        .expect("Failed to release mouse");
    page.locator("#input")
        .element()
        .await
        .expect("Missing input")
        .focus()
        .await
        .expect("Failed to focus input");
    page.keyboard()
        .down("Shift")
        .await
        .expect("Failed to press shift");
    page.release_all_inputs()
        .await
        .expect("Failed to release held inputs");

    let events: Vec<String> = page
        .eval("window.events")
        .await
        .expect("Failed to read events");
    assert!(
        events.iter().any(|event| event == "mousedown:1"),
        "events: {events:?}"
    );
    assert!(
        events.iter().any(|event| event == "mouseup:0"),
        "events: {events:?}"
    );
    assert!(
        events.iter().any(|event| event == "keydown:Shift:true"),
        "events: {events:?}"
    );
    assert!(
        events.iter().any(|event| event == "keyup:Shift:false"),
        "events: {events:?}"
    );

    browser.close().await.expect("Failed to close browser");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_held_input_drag_coordinates_hover_and_human_pointer_through_page_state() {
    let (browser, page) = open(r"data:text/html,<div id='target' style='width:160px;height:160px'></div><script>window.pointerEvents=[];const target=document.getElementById('target');for(const type of ['mousemove','mousedown','mouseup'])target.addEventListener(type,e=>window.pointerEvents.push(`${type}:${e.buttons}`))</script>").await;

    let (x, y) = center(&page).await;
    page.mouse()
        .down(x, y, MouseButton::Right)
        .await
        .expect("Failed to hold right mouse button");

    let clone = page.clone();
    assert!(clone.locator("#target").hover().await.is_err());
    clone
        .mouse()
        .move_to(x, y)
        .await
        .expect("Failed to move held pointer");
    eoka::stealth::Human::new(&clone)
        .move_to(x, y)
        .await
        .expect("Failed to move held pointer");
    eoka::stealth::Human::new(&clone)
        .move_and_click(x, y)
        .await
        .expect("Failed to click held pointer");

    let events: Vec<String> = page
        .eval("window.pointerEvents")
        .await
        .expect("Failed to read pointer events");
    assert!(
        events.iter().any(|event| event == "mousemove:2"),
        "events: {events:?}"
    );
    let down = events
        .iter()
        .position(|event| event == "mousedown:3")
        .expect("human click must add its left button to held right: {events:?}");
    let up = events
        .iter()
        .position(|event| event == "mouseup:2")
        .expect("human click must preserve held right on left release: {events:?}");
    assert!(down < up, "events: {events:?}");

    page.mouse()
        .up(x, y, MouseButton::Right)
        .await
        .expect("Failed to release right mouse button");
    browser.close().await.expect("Failed to close browser");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_held_input_duplicate_attachment_shares_target_state() {
    let (browser, first) = open(r"data:text/html,<input id='input'><div id='target' style='width:160px;height:160px'></div><script>window.pointerEvents=[];const target=document.getElementById('target');target.addEventListener('mousemove',e=>window.pointerEvents.push(`move:${e.buttons}`));window.keyEvents=[];const input=document.getElementById('input');for(const type of ['keydown','keyup'])input.addEventListener(type,e=>window.keyEvents.push(`${type}:${e.key}:${e.ctrlKey}`))</script>").await;
    let second = browser
        .attach_page(first.target_id())
        .await
        .expect("Failed to attach second Page handle");

    let (x, y) = center(&first).await;
    first
        .mouse()
        .down(x, y, MouseButton::Left)
        .await
        .expect("Failed to hold left mouse button");
    second
        .mouse()
        .move_to(x, y)
        .await
        .expect("Second Page failed to move held pointer");
    let pointer_events: Vec<String> = first
        .eval("window.pointerEvents")
        .await
        .expect("Failed to read pointer events");
    assert!(
        pointer_events.iter().any(|event| event == "move:1"),
        "pointer events: {pointer_events:?}"
    );
    first
        .mouse()
        .up(x, y, MouseButton::Left)
        .await
        .expect("Failed to release left mouse button");

    second
        .locator("#input")
        .element()
        .await
        .expect("Missing input")
        .focus()
        .await
        .expect("Failed to focus input");
    first
        .keyboard()
        .down("Ctrl")
        .await
        .expect("Failed to press control");
    second
        .keyboard()
        .down("a")
        .await
        .expect("Second Page failed to press a");
    second
        .keyboard()
        .up("a")
        .await
        .expect("Second Page failed to release a");
    first
        .keyboard()
        .up("Ctrl")
        .await
        .expect("Failed to release control");
    let key_events: Vec<String> = first
        .eval("window.keyEvents")
        .await
        .expect("Failed to read key events");
    assert!(
        key_events.iter().any(|event| event == "keydown:a:true"),
        "key events: {key_events:?}"
    );
    assert!(
        key_events.iter().any(|event| event == "keyup:a:true"),
        "key events: {key_events:?}"
    );

    browser.close().await.expect("Failed to close browser");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_held_input_human_session_constructor_and_modifier_key_press() {
    let (browser, page) = open(r"data:text/html,<input id='input'><div id='target' style='width:160px;height:160px'></div><script>window.pointerEvents=[];const target=document.getElementById('target');target.addEventListener('mousemove',e=>window.pointerEvents.push(`move:${e.buttons}`));window.keyEvents=[];const input=document.getElementById('input');for(const type of ['keydown','keyup'])input.addEventListener(type,e=>window.keyEvents.push(`${type}:${e.key}:${e.ctrlKey}`))</script>").await;

    let (x, y) = center(&page).await;
    page.mouse()
        .down(x, y, MouseButton::Right)
        .await
        .expect("Failed to hold right mouse button");
    // This is the source-compatible public constructor. Its moves must share
    // the same target state as Page rather than bypassing the held right mask.
    // A move to where the pointer already is sends nothing, so move within
    // the 160px target.
    Human::new(&page)
        .with_speed(HumanSpeed::Fast)
        .move_to(x + 40.0, y + 30.0)
        .await
        .expect("Session Human failed to move");
    let pointer_events: Vec<String> = page
        .eval("window.pointerEvents")
        .await
        .expect("Failed to read pointer events");
    assert!(
        pointer_events.iter().any(|event| event == "move:2"),
        "pointer events: {pointer_events:?}"
    );
    page.mouse()
        .up(x, y, MouseButton::Right)
        .await
        .expect("Failed to release right mouse button");

    page.locator("#input")
        .element()
        .await
        .expect("Missing input")
        .focus()
        .await
        .expect("Failed to focus input");
    page.keyboard()
        .down("Ctrl")
        .await
        .expect("Failed to press control");
    eoka::stealth::Human::new(&page)
        .with_speed(HumanSpeed::Fast)
        .press_key("a")
        .await
        .expect("Human key press failed");
    page.keyboard()
        .up("Ctrl")
        .await
        .expect("Failed to release control");
    let key_events: Vec<String> = page
        .eval("window.keyEvents")
        .await
        .expect("Failed to read key events");
    assert!(
        key_events.iter().any(|event| event == "keydown:a:true"),
        "key events: {key_events:?}"
    );
    assert!(
        key_events.iter().any(|event| event == "keyup:a:true"),
        "key events: {key_events:?}"
    );

    browser.close().await.expect("Failed to close browser");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_held_input_serializes_clone_masks_and_current_key_up_modifiers() {
    let (browser, page) = open(r"data:text/html,<input id='input'><div id='target' style='width:120px;height:120px'></div><script>window.pointerEvents=[];const target=document.getElementById('target');target.addEventListener('mousedown',e=>window.pointerEvents.push(`down:${e.buttons}`));target.addEventListener('mouseup',e=>window.pointerEvents.push(`up:${e.buttons}`));window.keyEvents=[];const input=document.getElementById('input');for(const type of ['keydown','keyup'])input.addEventListener(type,e=>window.keyEvents.push(`${type}:${e.key}:${e.ctrlKey}`))</script>").await;

    let (x, y) = center(&page).await;
    let other_page = page.clone();
    let (left, right) = tokio::join!(
        page.mouse().down(x, y, MouseButton::Left),
        other_page.mouse().down(x, y, MouseButton::Right)
    );
    left.expect("Failed to press left mouse button");
    right.expect("Failed to press right mouse button");
    page.release_all_inputs()
        .await
        .expect("Failed to release mouse buttons");
    let pointer_events: Vec<String> = page
        .eval("window.pointerEvents")
        .await
        .expect("Failed to read pointer events");
    assert!(
        pointer_events.iter().any(|event| event == "down:3"),
        "pointer events: {pointer_events:?}"
    );

    page.locator("#input")
        .element()
        .await
        .expect("Missing input")
        .focus()
        .await
        .expect("Failed to focus input");
    page.keyboard()
        .down("Ctrl")
        .await
        .expect("Failed to press control");
    page.keyboard().down("a").await.expect("Failed to press a");
    page.keyboard()
        .up("Ctrl")
        .await
        .expect("Failed to release control");
    page.keyboard().up("a").await.expect("Failed to release a");
    let key_events: Vec<String> = page
        .eval("window.keyEvents")
        .await
        .expect("Failed to read key events");
    assert!(
        key_events.iter().any(|event| event == "keydown:a:true"),
        "key events: {key_events:?}"
    );
    assert!(
        key_events.iter().any(|event| event == "keyup:a:false"),
        "key events: {key_events:?}"
    );

    browser.close().await.expect("Failed to close browser");
}

/// Tells of each event as `type:shift:detail` in `log`.
const TELLS: &str = "<!doctype html><body style='margin:0;height:3000px'><div id='target' style='width:300px;height:300px'></div><p id='wheeled' hidden>wheeled</p><script>log=[];addEventListener('wheel',()=>wheeled.hidden=false);for(const type of ['mousemove','mousedown','mouseup','click','dblclick','wheel'])addEventListener(type,e=>log.push(`${type}:${e.shiftKey?'S':''}:${e.type==='wheel'||e.type==='mousemove'?'':e.detail}`))</script><p id='ready'>ready</p>";

async fn log(page: &Page) -> Vec<String> {
    page.eval("log.splice(0)").await.unwrap()
}

// Regression: mouse events said that no key was down, so Shift+click was a
// plain click, and eoka reported success.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn mouse_events_carry_the_keys_that_are_held() {
    let fixture = support::HttpFixture::html(TELLS).await;
    let (browser, page) = open(&fixture.url).await;
    let other = browser.new_page("about:blank").await.unwrap();
    other.goto(&fixture.url).await.unwrap();
    let mouse = page.mouse();
    page.keyboard().down("Shift").await.unwrap();
    mouse.move_to(40.0, 40.0).await.unwrap();
    mouse.click(40.0, 40.0).await.unwrap();
    let human = Human::new(&page).with_speed(HumanSpeed::Fast);
    human.drag_by(60.0, 60.0, 80.0).await.unwrap();
    human.scroll(100.0).await.unwrap();
    page.wait_until(eoka::Expectation::visible("#wheeled"))
        .await
        .unwrap();
    let events = log(&page).await;
    for kind in ["mousemove", "mousedown", "mouseup", "click", "wheel"] {
        assert!(events.iter().any(|e| e.starts_with(kind)), "{events:?}");
    }
    assert!(events.iter().all(|e| e.contains(":S:")), "{events:?}");

    // The key is down in one tab only.
    other.mouse().move_to(40.0, 40.0).await.unwrap();
    other.mouse().click(40.0, 40.0).await.unwrap();
    let events = log(&other).await;
    assert!(events.iter().any(|e| e == "click::1"), "{events:?}");
    assert!(!events.iter().any(|e| e.contains('S')), "{events:?}");

    // Released, it is gone from the events.
    page.keyboard().up("Shift").await.unwrap();
    mouse.click(200.0, 30.0).await.unwrap();
    // A slow page may hear of the last notches of the scroll only now.
    let mut events = log(&page).await;
    events.retain(|e| !e.starts_with("wheel"));
    assert!(events.iter().any(|e| e == "click::1"), "{events:?}");
    assert!(!events.iter().any(|e| e.contains('S')), "{events:?}");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_new_document_does_not_get_the_keys_of_the_last_one() {
    let fixture = support::HttpFixture::html(TELLS).await;
    let (browser, page) = open(&fixture.url).await;
    // Another session of the tab has seen fewer documents than the first.
    let attached = browser.attach_page(page.target_id()).await.unwrap();
    page.keyboard().down("Shift").await.unwrap();
    attached.mouse().click(40.0, 40.0).await.unwrap();
    let events = log(&page).await;
    assert!(events.iter().any(|e| e == "click:S:1"), "{events:?}");

    page.eval("ready.remove();location.reload()")
        .discard()
        .await
        .unwrap();
    page.wait_until(eoka::Expectation::visible("#ready"))
        .await
        .unwrap();
    page.mouse().click(200.0, 40.0).await.unwrap();
    let events = log(&page).await;
    assert!(events.iter().any(|e| e == "click::1"), "{events:?}");

    // It can be pressed again, and then released once.
    page.keyboard().down("Shift").await.unwrap();
    page.mouse().click(40.0, 200.0).await.unwrap();
    let events = log(&page).await;
    assert!(events.iter().any(|e| e == "click:S:1"), "{events:?}");
    page.keyboard().up("Shift").await.unwrap();
    assert!(page.keyboard().up("Shift").await.is_err());
    browser.close().await.unwrap();
}

// Regression: every raw press said it was the first of its row.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn raw_clicks_in_quick_succession_make_a_double_click() {
    let fixture = support::HttpFixture::html(TELLS).await;
    let (browser, page) = open(&fixture.url).await;
    let mut events = Vec::new();
    // A slow machine may take longer over two clicks than a double click may.
    for _ in 0..40 {
        page.mouse().click(40.0, 40.0).await.unwrap();
        page.mouse().click(40.0, 40.0).await.unwrap();
        events = log(&page).await;
        if events.iter().any(|e| e == "dblclick::2") {
            break;
        }
    }
    assert!(events.iter().any(|e| e == "dblclick::2"), "{events:?}");
    // Elsewhere, and by an action, a new row begins.
    page.mouse().click(200.0, 40.0).await.unwrap();
    page.mouse().click(200.0, 200.0).await.unwrap();
    page.locator("#target").click().await.unwrap();
    let events = log(&page).await;
    let clicks: Vec<_> = events.iter().filter(|e| e.contains("click")).collect();
    assert_eq!(clicks, ["click::1"; 3], "{events:?}");
    browser.close().await.unwrap();
}
