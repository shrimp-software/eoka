//! What a page gets while the mouse is held, through every way to drag.

use crate::support::{self, HttpFixture, Response};
use eoka::{Expectation, LocatorSpec, Mode, MouseButton, Page};
use std::time::Duration;

const BOX: &str = "position:absolute;left:100px;top:100px;width:60px;height:40px;background:#08f";
const IMG: &str = "<img src=\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='60' height='40'/>\" style='display:block;width:60px;height:40px'>";
/// Moves `#t` with the pointer it captured.
const CAPTURE: &str = "t.onpointerdown=e=>{from=e.clientX;t.setPointerCapture(e.pointerId)};var got=0;t.addEventListener('gotpointercapture',()=>got=1);
t.onpointermove=e=>{if(from!=null&&t.hasPointerCapture(e.pointerId))moved=e.clientX-from};t.onpointerup=()=>from=null";
/// Moves `#t` from handlers on the document.
const DOCUMENT: &str = "document.onmousedown=e=>{from=e.clientX};document.onmousemove=e=>{if(from!=null)moved=e.clientX-from};document.onmouseup=()=>{from=null}";

struct Pattern {
    name: &'static str,
    body: String,
    script: &'static str,
    /// Holds after a drag of `#t` by 100px to the right.
    works: &'static str,
}

fn pattern(name: &'static str, body: String, script: &'static str, works: &'static str) -> Pattern {
    Pattern {
        name,
        body,
        script,
        works,
    }
}

fn patterns() -> Vec<Pattern> {
    let boxed = |tag: &str, inner: &str| format!("<{tag} id=t style='{BOX}'>{inner}</div></a>");
    // A person's last move comes within a pixel or two of the release.
    let moved = "Math.abs(moved-100)<=2";
    vec![
        // These did nothing while held moves named no button.
        pattern("pointer capture", boxed("div", ""), CAPTURE, moved),
        pattern("capture on an image", boxed("div", IMG), CAPTURE, moved),
        pattern("capture on a link", boxed("a href='#x'", "a"), CAPTURE, moved),
        pattern(
            "a library that wants the button",
            boxed("div", "card"),
            // jQuery UI ends its drag at a move whose `which` is 0.
            "t.onmousedown=e=>{from=e.clientX;e.preventDefault()};document.onmousemove=e=>{if(!e.which)from=null;if(from!=null)moved=e.clientX-from}",
            moved,
        ),
        pattern(
            "range",
            "<input id=t type=range min=0 max=100 value=50 style='position:absolute;left:0;top:110px;width:260px;height:20px;margin:0'>".into(),
            "",
            "+t.value>85",
        ),
        pattern(
            "text",
            "<p id=t style='position:absolute;left:100px;top:80px;width:60px;white-space:nowrap'>alpha beta gamma delta epsilon</p>".into(),
            "",
            "getSelection().toString().length>5",
        ),
        // These worked, and naming the button alone breaks most of them.
        pattern("document handlers", boxed("div", ""), DOCUMENT, moved),
        pattern("an image", boxed("div", IMG), DOCUMENT, moved),
        pattern("a link", boxed("a href='#x'", "a"), DOCUMENT, moved),
        pattern(
            "selected text",
            boxed("div", "words"),
            "getSelection().selectAllChildren(t);document.onmousedown=e=>{from=e.clientX};document.onmousemove=e=>{if(from!=null)moved=e.clientX-from}",
            moved,
        ),
        pattern(
            "an image in a closed shadow root",
            boxed("div", ""),
            "t.attachShadow({mode:'closed'}).innerHTML=\"<img src='data:image/gif;base64,R0lGODlhAQABAAAAACw=' width=60 height=40>\";document.onmousedown=e=>{from=e.clientX};document.onmousemove=e=>{if(from!=null)moved=e.clientX-from}",
            moved,
        ),
        pattern(
            "a canvas",
            format!("<canvas id=t style='{BOX}' width=60 height=40></canvas>"),
            DOCUMENT,
            moved,
        ),
        pattern(
            "an image in a frame",
            format!("<iframe id=t style='{BOX};border:0' srcdoc=\"<body style='margin:0'><img src='data:image/gif;base64,R0lGODlhAQABAAAAACw=' width=60 height=40><script>let from;onmousedown=e=>{{from=e.clientX}};onmousemove=e=>{{if(from!=null)parent.moved=e.clientX-from}};document.addEventListener('dragstart',()=>parent.started=1)</script>\"></iframe>"),
            "",
            moved,
        ),
    ]
}

#[derive(Clone, Copy, Debug)]
enum Way {
    Locator,
    Mouse,
    Human,
}

/// Drag `#t` from (130, 120) by 100px.
async fn drag(page: &Page, way: Way) {
    match way {
        Way::Locator => drop(page.locator("#t").drag(100.0, 0.0).await.unwrap()),
        Way::Mouse => mouse_drag(page, (100.0, 0.0), MouseButton::Left).await,
        Way::Human => {
            let human = eoka::stealth::Human::new(page).with_speed(eoka::HumanSpeed::Fast);
            human.drag_by(130.0, 120.0, 100.0).await.unwrap();
        }
    }
}

async fn mouse_drag(page: &Page, (dx, dy): (f64, f64), button: MouseButton) {
    let mouse = page.mouse();
    mouse.move_to(130.0, 120.0).await.unwrap();
    mouse.down(130.0, 120.0, button).await.unwrap();
    for step in 1..=10 {
        let part = f64::from(step) / 10.0;
        mouse
            .move_to(130.0 + dx * part, 120.0 + dy * part)
            .await
            .unwrap();
    }
    mouse.up(130.0 + dx, 120.0 + dy, button).await.unwrap();
}

async fn holds(page: &Page, condition: &str) -> bool {
    page.eval(condition).no_await().await.unwrap()
}

/// A page with `body` that records what it sees, then runs `script`.
fn document(body: &str, script: &str) -> String {
    format!(
        "<!doctype html><body style='margin:0;font-size:20px'>{body}<script>
        var from=null,moved=null,started=0,whiches=[];
        document.addEventListener('dragstart',()=>started++);
        document.addEventListener('mousemove',e=>{{if(e.buttons)whiches.push(e.which)}},true);
        var seen=()=>JSON.stringify({{moved,started,whiches,selected:getSelection().toString()}});
        {script}</script>"
    )
}

async fn serve(pages: Vec<String>) -> HttpFixture {
    HttpFixture::start(move |request| {
        let index = request.target.trim_start_matches('/').parse::<usize>();
        let page = index.ok().and_then(|index| pages.get(index).cloned());
        async move { Response::html(&page.unwrap_or_default()) }
    })
    .await
}

/// Every way to drag, at machine speed and as a person.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn every_drag_reaches_the_page() {
    let patterns = patterns();
    let pages = patterns.iter().map(|p| document(&p.body, p.script));
    let fixture = serve(pages.collect()).await;
    let mut failed = Vec::new();
    for (mode, ways) in [
        (Mode::Plain, &[Way::Locator, Way::Mouse][..]),
        (Mode::default(), &[Way::Locator]),
    ] {
        let browser = support::launch(|c| c.mode = mode).await;
        let page = browser.new_page("about:blank").await.unwrap();
        for (index, pattern) in patterns.iter().enumerate() {
            for &way in ways {
                page.goto(format!("{}{index}", fixture.url)).await.unwrap();
                // A navigation does not wait for frames, which are still blank
                // when their page is interactive, and raw input goes in at once.
                page.eval("new Promise(done=>document.readyState==='complete'?done():addEventListener('load',done))")
                    .discard()
                    .await
                    .unwrap();
                drag(&page, way).await;
                let works = format!("{} && started===0", pattern.works);
                if !holds(&page, &works).await {
                    let seen: String = page.eval("seen()").no_await().await.unwrap();
                    failed.push(format!("{} by {way:?}: {seen}", pattern.name));
                }
            }
        }
        browser.close().await.unwrap();
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn other_buttons_keep_a_capture_too() {
    let fixture = serve(vec![document(
        &format!("<div id=t style='{BOX}'></div>"),
        CAPTURE,
    )])
    .await;
    let browser = support::browser().await;
    let page = browser
        .new_page(&format!("{}0", fixture.url))
        .await
        .unwrap();
    for (button, which) in [(MouseButton::Middle, 2), (MouseButton::Right, 3)] {
        page.eval("moved=null;whiches=[]")
            .no_await()
            .discard()
            .await
            .unwrap();
        mouse_drag(&page, (100.0, 0.0), button).await;
        let seen: String = page.eval("seen()").no_await().await.unwrap();
        let works = format!("moved===100 && whiches.every(w=>w==={which})");
        assert!(holds(&page, &works).await, "{button:?}: {seen}");
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_mouse_drag_leaves_drag_and_drop_to_the_next_drag() {
    let card = format!("<div id=t draggable=true style='{BOX}'>card</div>");
    let fixture = serve(vec![document(
        &card,
        &format!("{DOCUMENT};t.ondragend=()=>t.textContent='ended'"),
    )])
    .await;
    let browser = support::browser().await;
    let page = browser
        .new_page(&format!("{}0", fixture.url))
        .await
        .unwrap();
    for way in [Way::Mouse, Way::Human] {
        drag(&page, way).await;
        let seen: String = page.eval("seen()").no_await().await.unwrap();
        assert!(
            holds(&page, "Math.abs(moved-100)<=2 && started===0").await,
            "{way:?}: {seen}"
        );
    }
    page.locator("#t").drag(100.0, 0.0).await.unwrap();
    page.wait_until(Expectation::text("#t", "ended"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn dragging_a_handle_does_not_scroll_its_list() {
    let list = |handle: &str| {
        let list = format!(
            "<div id=list style='position:absolute;left:50px;top:50px;width:200px;height:100px;overflow:auto'>
            <div style='height:1000px'><div style='position:absolute;left:50px;top:50px;width:60px;height:40px'>{handle}</div>
            some words the pointer passes on its way</div></div>"
        );
        document(&list, DOCUMENT)
    };
    let handles = [
        "",
        "<div style='height:40px;cursor:grab'>card</div>",
        "<svg width=60 height=40><rect width=60 height=40 /></svg>",
        "<div style='height:18px'></div><div style='height:22px'></div>",
        IMG,
    ];
    let fixture = serve(handles.map(list).into()).await;
    let browser = support::browser().await;
    let page = browser.new_page("about:blank").await.unwrap();
    for index in 0..handles.len() {
        page.goto(format!("{}{index}", fixture.url)).await.unwrap();
        mouse_drag(&page, (30.0, 150.0), MouseButton::Left).await;
        let seen: String = page.eval("seen()").no_await().await.unwrap();
        assert!(
            holds(
                &page,
                "moved===30 && !list.scrollTop && getSelection().isCollapsed"
            )
            .await,
            "{index}: {seen}"
        );
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_frame_of_another_site_keeps_its_mouse_moves() {
    let fixture = HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        Response::html(&match request.target.as_str() {
            "/" => format!("<body style='margin:0'><iframe style='position:absolute;left:0;top:0;width:500px;height:300px;border:0' src='http://b.test:{port}/image'></iframe>"),
            "/image" => document(
                &format!("<div id=t style='{BOX}'>{IMG}</div>"),
                "var at,got;t.onpointerdown=e=>t.setPointerCapture(e.pointerId);t.addEventListener('gotpointercapture',()=>got=1);
                window.onmousedown=e=>{at=e.clientX;got=0};window.seen=[];
                window.onmousemove=e=>{seen.push([e.clientX,e.buttons,Math.round(e.timeStamp)]);if(e.buttons)moved=e.clientX-at};
                window.onmouseup=e=>{t.title=[moved,started,got];document.body.title=JSON.stringify([seen,e.clientX,Math.round(e.timeStamp)])}",
            ),
            _ => String::new(),
        })
    })
    .await;
    let browser = support::site_isolated_browser().await;
    let page = browser
        .new_page(&format!("http://a.test:{}/", fixture.port()))
        .await
        .unwrap();
    // A frame of another site can be listed before its address is known.
    let find = async {
        loop {
            let frames = page.frames().await.unwrap();
            if let Some(found) = frames.into_iter().find(|f| f.info.url.ends_with("/image")) {
                break found.info.id;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let id = tokio::time::timeout(Duration::from_secs(20), find)
        .await
        .expect("the frame loads");
    let inside = LocatorSpec::css("#t").in_frame(id.clone());
    page.wait_until(Expectation::visible(inside.clone()))
        .await
        .unwrap();
    // Chrome sends input to a new frame of another site only once it has drawn
    // it; raw input before that goes to the page around it. A hover makes sure.
    page.locator(inside.clone()).hover().await.unwrap();
    // Its document is out of reach of coordinates: moves as before, no drag.
    // A locator knows the frame, so there the capture holds as well.
    for (locator, captured) in [(false, 0), (true, 1)] {
        if locator {
            page.locator(inside.clone()).drag(100.0, 0.0).await.unwrap();
        } else {
            mouse_drag(&page, (100.0, 0.0), MouseButton::Left).await;
        }
        // Evaluated apart from the page's own variables.
        let seen: String = page
            .eval("t.title")
            .frame(eoka::Frame::Id(id.clone()))
            .no_await()
            .await
            .unwrap();
        let events: String = page
            .eval("document.body.title")
            .frame(eoka::Frame::Id(id.clone()))
            .no_await()
            .await
            .unwrap();
        assert_eq!(
            seen,
            format!("100,0,{captured}"),
            "locator: {locator}, events: {events}"
        );
    }
    browser.close().await.unwrap();
}
