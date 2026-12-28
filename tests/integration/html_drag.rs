//! HTML drag and drop (`draggable`, `dragstart`, `drop`) through `drag`.

use crate::support::{self, HttpFixture, Response};
use eoka::{ErrorCode, Expectation, LocatorSpec, Mode, MouseButton, Page};
use std::time::Duration;

/// Records every event once per run of equal ones, `!` marking an untrusted one.
const LOG: &str = "<script>
window.log=[];for(const t of ['mousedown','mousemove','mouseup','dragstart','dragenter','dragover','drop','dragend','click'])
addEventListener(t,e=>{const s=t+':'+(e.target.id||'-')+(e.isTrusted?'':'!');if(log.at(-1)!==s)log.push(s)},true);
</script>";

/// A card at (60, 60) and a list at (400, 100) that takes it.
const BOARD: &str = "<!doctype html><body style='margin:0'>
<div id=card draggable=true style='position:absolute;left:20px;top:20px;width:80px;height:80px;background:#fa0'><span id=label>card</span></div>
<div id=list style='position:absolute;left:300px;top:0;width:200px;height:200px;background:#ddd'>list</div>
<button id=after style='position:absolute;left:20px;top:300px'>after</button><p id=out style='position:absolute;top:350px'>-</p><p id=state style='position:absolute;top:350px;left:500px'>idle</p>
<script>
card.ondragstart=e=>{state.textContent='dragging';e.dataTransfer.effectAllowed=window.allowed||'move';e.dataTransfer.setData('text/plain','hello');e.dataTransfer.setData('application/x-card','{\"id\":1}')};
list.ondragover=e=>{e.preventDefault();e.dataTransfer.dropEffect='move'};
list.ondrop=e=>{e.preventDefault();out.textContent='dropped '+[...e.dataTransfer.types].map(t=>t+'='+e.dataTransfer.getData(t)).join(' ')};
card.ondragend=e=>{state.textContent='ended';window.ended=e.dataTransfer.dropEffect};
after.onclick=()=>out.textContent='clicked';
</script>";

const DROPPED: &str = r#"dropped text/plain=hello application/x-card={"id":1}"#;

async fn serve(body: String) -> HttpFixture {
    HttpFixture::start(move |_| {
        let body = body.clone();
        async move { Response::html(&body) }
    })
    .await
}

async fn log(page: &Page) -> Vec<String> {
    page.eval("log").no_await().await.unwrap()
}

async fn run(page: &Page, script: &str) {
    page.eval(script).no_await().discard().await.unwrap();
}

/// Where each event first appears in `log`, which must hold them all.
fn first(log: &[String], events: &[&str]) -> Vec<usize> {
    events
        .iter()
        .map(|event| {
            log.iter()
                .position(|seen| seen == event)
                .unwrap_or_else(|| panic!("no {event} in {log:?}"))
        })
        .collect()
}

async fn drops_a_card(headless: bool, mode: Mode) {
    let fixture = serve(format!("{BOARD}{LOG}")).await;
    let browser = support::launch(|c| {
        c.launch.headless = headless;
        c.mode = mode;
    })
    .await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    // The second drag starts on a child of the draggable element.
    for target in ["#card", "#label"] {
        run(&page, "log=[];out.textContent='-';window.ended=null").await;
        page.locator(target)
            .drag(340.0, 40.0)
            .expect(Expectation::text("#out", DROPPED))
            .await
            .unwrap();
        let log = log(&page).await;
        let order = first(
            &log,
            &[
                "dragstart:card",
                "dragenter:list",
                "dragover:list",
                "drop:list",
                "dragend:card",
            ],
        );
        assert!(order.is_sorted(), "{log:?}");
        assert_eq!(order[4], log.len() - 1, "{log:?}");
        assert!(!log.iter().any(|event| event.ends_with('!')), "{log:?}");
        let ended: String = page.eval("window.ended").no_await().await.unwrap();
        assert_eq!(ended, "move");
    }
    page.locator("#after")
        .click()
        .expect(Expectation::text("#out", "clicked"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_card_drops_with_its_data() {
    drops_a_card(true, Mode::default()).await;
    drops_a_card(true, Mode::Plain).await;
}

#[tokio::test]
#[ignore = "requires headed Chrome and DISPLAY"]
async fn a_card_drops_in_a_headed_browser() {
    drops_a_card(false, Mode::default()).await;
    drops_a_card(false, Mode::Plain).await;
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_refused_drop_is_named_when_the_expectation_fails() {
    let fixture = serve(format!("{BOARD}{LOG}")).await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    // The source allows only a copy and the list only a move.
    run(&page, "window.allowed='copy'").await;
    let error = page
        .locator("#card")
        .drag(340.0, 40.0)
        .expect(Expectation::text("#out", DROPPED))
        .timeout(Duration::from_secs(5))
        .await
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::ActionTimeout);
    assert!(
        error.to_string().contains("did not accept the drop"),
        "{error}"
    );
    let seen = log(&page).await;
    assert!(!seen.contains(&"drop:list".into()), "{seen:?}");
    first(&seen, &["dragend:card"]);
    // Without an expectation the receipt claims nothing.
    let receipt = page.locator("#card").drag(340.0, 40.0).await.unwrap();
    assert!(receipt.verification.is_none());
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn drags_the_page_does_not_mark_draggable_send_what_they_did() {
    let fixture = serve(format!(
        "{LOG}<body style='margin:0;font-size:30px'><div id=late style='width:80px;height:80px'>late</div>
        <div id=own draggable=true style='width:80px;height:80px'>own</div>
        <div id=text style='width:600px;height:80px;line-height:80px'>some words to select in here</div>
        <a id=link href='/x' style='display:block;width:80px;height:80px'>link</a>
        <script>late.onpointerdown=()=>{{late.draggable=true}};own.ondragstart=e=>e.preventDefault()</script>"
    ))
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    // A library may mark its element only as it is pressed.
    page.locator("#late").drag(200.0, 0.0).await.unwrap();
    first(&log(&page).await, &["dragstart:late", "dragend:late"]);
    // A page that cancels `dragstart` follows the mouse itself.
    run(&page, "log=[]").await;
    page.locator("#own").drag(200.0, 0.0).await.unwrap();
    let seen = log(&page).await;
    assert!(seen.iter().any(|e| e.starts_with("mouseup:")), "{seen:?}");
    // No native drag where the page asks for none; only text is selected.
    for (target, selects) in [("#text", true), ("#link", false)] {
        run(&page, "log=[];getSelection().empty()").await;
        page.locator(target).drag(200.0, 0.0).await.unwrap();
        let seen = log(&page).await;
        // The log's listener is older than the one that cancels `dragstart`.
        let mut drags = seen.iter().filter(|e| e.starts_with("drag"));
        assert!(drags.all(|e| e == "dragstart:link"), "{seen:?}");
        assert!(seen.iter().any(|e| e.starts_with("mouseup:")), "{seen:?}");
        let selected: String = page
            .eval("getSelection().toString()")
            .no_await()
            .await
            .unwrap();
        assert_eq!(!selected.is_empty(), selects, "{target}: {selected}");
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_card_crosses_the_edge_of_an_iframe() {
    let fixture = HttpFixture::start(|request| async move {
        let port = request.headers["host"]
            .rsplit(':')
            .next()
            .unwrap()
            .to_owned();
        // Tops hold two frames below their own card and list: one of their
        // own site, one of another.
        let frame = "position:absolute;top:400px;width:520px;height:330px;border:0";
        Response::html(&if request.target == "/" {
            format!(
                "{BOARD}<iframe src='/card' style='{frame};left:0'></iframe>
                <iframe src='http://b.test:{port}/card' style='{frame};left:540px'></iframe>"
            )
        } else {
            BOARD.to_owned()
        })
    })
    .await;
    let browser = support::site_isolated_browser().await;
    let page = browser
        .new_page(&format!("http://a.test:{}/", fixture.port()))
        .await
        .unwrap();
    page.wait_until(Expectation::DocumentReady).await.unwrap();
    for (host, left) in [("a.test", 0.0), ("b.test", 540.0)] {
        // A frame of another site can be listed before its address is known.
        let find = async {
            loop {
                let frames = page.frames().await.unwrap();
                let found = frames
                    .into_iter()
                    .find(|f| f.info.url.contains(host) && f.info.url.ends_with("/card"));
                if let Some(found) = found {
                    break found.info.id;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let id = tokio::time::timeout(Duration::from_secs(20), find)
            .await
            .expect("both frames load");
        let inside = |css: &str| LocatorSpec::css(css).in_frame(id.clone());
        run(&page, "out.textContent='-'").await;
        page.locator(inside("#card"))
            .drag(340.0 - left, -360.0)
            .expect(Expectation::text("#out", DROPPED))
            .await
            .unwrap();
        page.wait_until(Expectation::text(inside("#state"), "ended"))
            .await
            .unwrap();
        page.locator("#card")
            .drag(340.0 + left, 440.0)
            .expect(Expectation::text(inside("#out"), DROPPED))
            .await
            .unwrap();
        page.wait_until(Expectation::text("#state", "ended"))
            .await
            .unwrap();
        // Both pages take the mouse again.
        for (button, out) in [
            (LocatorSpec::css("#after"), LocatorSpec::css("#out")),
            (inside("#after"), inside("#out")),
        ] {
            page.locator(button)
                .click()
                .expect(Expectation::text(out, "clicked"))
                .await
                .unwrap();
        }
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_abandoned_drag_drops_nothing_and_the_next_one_works() {
    let fixture = serve(format!("{BOARD}{LOG}")).await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    // Every `dragover` of the list takes long enough to give up in the middle.
    run(
        &page,
        "let slow=e=>{state.textContent='over';const t=Date.now();while(Date.now()-t<300);};list.addEventListener('dragover',slow)",
    )
    .await;
    let owned = page.clone();
    let drag = tokio::spawn(async move { owned.locator("#card").drag(340.0, 40.0).await });
    page.wait_until(Expectation::text("#state", "over"))
        .await
        .unwrap();
    drag.abort();
    let _ = drag.await;
    page.wait_until(Expectation::text("#state", "ended"))
        .await
        .unwrap();
    // An abandoned drag must not move the card to where it happened to be.
    run(&page, "list.removeEventListener('dragover',slow)").await;
    let seen = log(&page).await;
    assert!(!seen.contains(&"drop:list".into()), "{seen:?}");
    page.locator("#card")
        .drag(340.0, 40.0)
        .expect(Expectation::text("#out", DROPPED))
        .await
        .unwrap();
    page.mouse()
        .down(400.0, 100.0, MouseButton::Left)
        .await
        .unwrap();
    page.mouse()
        .up(400.0, 100.0, MouseButton::Left)
        .await
        .unwrap();
    assert!(log(&page).await.contains(&"mouseup:list".into()));
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_dialog_in_the_drop_handler_ends_the_drag() {
    let fixture = serve(format!(
        "{BOARD}<script>list.addEventListener('drop',()=>{{out.textContent=confirm('move?')}})</script>"
    ))
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let receipt = page.locator("#card").drag(340.0, 40.0).await.unwrap();
    assert_eq!(receipt.dialog, Some(eoka::DialogKind::Confirm));
    page.handle_dialog(eoka::DialogResponse::Accept)
        .await
        .unwrap();
    page.wait_until(Expectation::text("#out", "true"))
        .await
        .unwrap();
    page.locator("#after")
        .click()
        .expect(Expectation::text("#out", "clicked"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}
