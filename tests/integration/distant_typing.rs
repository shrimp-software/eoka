//! Sequential typing into a browser far away: characters go out on a clock
//! instead of waiting for each answer, and a guard in the page keeps them in
//! the field they were typed for. Each scenario has the page do something
//! about the third character while the next ones are on their way.

use crate::support::{self, HttpFixture, Relay, Response};
use eoka::{Action, Browser, DialogResponse, ErrorCode, InputMode, LocatorSpec, Page};
use serde_json::{json, Value};
use std::future::IntoFuture;
use std::ops::RangeInclusive;
use std::time::Duration;

/// One way; a round trip takes twice as long.
const DELAY: Duration = Duration::from_millis(50);

/// Logs what a page sees of every key.
const LOG: &str = "window.seen=[];for(const type of ['keydown','keypress','beforeinput','input','keyup'])document.addEventListener(type,e=>seen.push([type,e.key??e.data,e.target.id,e.target.value??e.target.textContent].join(':')),true);";

struct Distant {
    owner: Browser,
    browser: Browser,
    relay: Relay,
}

impl Distant {
    async fn start() -> Self {
        Self::with_delay(DELAY..=DELAY).await
    }

    async fn with_delay(delay: RangeInclusive<Duration>) -> Self {
        let owner = support::browser_with(|c| c.mode = eoka::Mode::Plain).await;
        let relay = Relay::start(owner.endpoint().unwrap(), delay).await;
        let browser = Browser::connect(relay.endpoint.as_str()).await.unwrap();
        Self {
            owner,
            browser,
            relay,
        }
    }
}

/// Serves `/next`, a page that focuses its field, and `body` with [`LOG`].
async fn fixture(body: &'static str, script: &'static str) -> HttpFixture {
    HttpFixture::start(move |request| async move {
        if request.target == "/next" {
            return Response::html("<input id=next autofocus>");
        }
        Response::html(&format!("{body}<script>{LOG}{script}</script>"))
    })
    .await
}

fn typing(page: &Page, text: &str) -> eoka::ActionCall {
    page.act(Action::Type {
        target: Some(LocatorSpec::css("#field")),
        text: text.into(),
        input_mode: Some(InputMode::Sequential),
    })
}

async fn value(page: &Page, id: &str) -> String {
    let read = format!("(e=>e.value??e.textContent)(document.getElementById('{id}'))");
    page.eval(&read).await.unwrap()
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn keys_leave_before_the_answers_to_the_ones_before() {
    let distant = Distant::start().await;
    let fixture = fixture("<input id=field>", "").await;
    let page = distant.browser.new_page(&fixture.url).await.unwrap();
    let text = "abcdefghijklmnopqrstuvwxyz";
    // Two characters go out one at a time, down and up. From the third on
    // Chrome's answers do not arrive, and the next ten still leave.
    distant.relay.withhold_answers_at(5);
    let typing = tokio::spawn(typing(&page, text).into_future());
    distant.relay.sent(4 + 2 * 10).await;
    distant.relay.withhold_answers_at(usize::MAX);
    typing.await.unwrap().unwrap();
    assert_eq!(value(&page, "field").await, text);
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn a_page_that_moves_on_at_once_gets_no_key_without_an_answer() {
    let distant = Distant::start().await;
    let fixture = fixture(
        "<input id=field maxlength=1><input id=other>",
        "field.oninput=()=>other.focus()",
    )
    .await;
    let page = distant.browser.new_page(&fixture.url).await.unwrap();
    let error = typing(&page, "123456789012").await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::ActionabilityChanged, "{error}");
    let keys: Vec<String> = page
        .eval("seen.filter(e=>/^key(down|up)/.test(e))")
        .await
        .unwrap();
    assert_eq!(keys, ["keydown:1:field:", "keyup:1:other:"]);
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn an_unsteady_connection_types_the_same_text_in_the_same_place() {
    let distant = Distant::with_delay(Duration::from_millis(20)..=Duration::from_millis(400)).await;
    let text = "the quick brown fox";
    let plain = fixture("<input id=field>", "").await;
    let page = distant.browser.new_page(&plain.url).await.unwrap();
    typing(&page, text)
        .timeout(Duration::from_secs(120))
        .await
        .unwrap();
    assert_eq!(value(&page, "field").await, text);
    let downs: usize = page
        .eval("seen.filter(e=>e.startsWith('keydown')).length")
        .await
        .unwrap();
    assert_eq!(downs, text.len());

    let moves = fixture(
        "<input id=field><input id=other>",
        "field.oninput=()=>{if(field.value.length===5)setTimeout(()=>other.focus())}",
    )
    .await;
    let leaves = fixture(
        "<input id=field>",
        "field.oninput=()=>{if(field.value.length===5)location='/next'}",
    )
    .await;
    for _ in 0..2 {
        page.goto(&moves.url).await.unwrap();
        let error = typing(&page, text).await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::ActionabilityChanged, "{error}");
        assert_eq!(value(&page, "field").await, "the q");
        assert_eq!(value(&page, "other").await, "");

        page.goto(&leaves.url).await.unwrap();
        let error = typing(&page, text).await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::TargetStale, "{error}");
        page.act(Action::type_text("#next", "new")).await.unwrap();
        assert_eq!(value(&page, "next").await, "new");
    }
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn a_distant_page_sees_the_same_keys_in_the_same_order() {
    let distant = Distant::start().await;
    let text = "The quick brown fox jumps over 13 dogs!";
    for (body, script) in [
        ("<input id=field>", ""),
        ("<input id=field maxlength=5>", ""),
        ("<textarea id=field></textarea>", ""),
        ("<div id=field contenteditable></div>", ""),
        // Reformats at once, rewrites in a microtask, and in a timer.
        ("<input id=field>", "field.oninput=()=>{field.value=field.value.replace(/\\W/g,'').replace(/(.{4})(?=.)/g,'$1 ')}"),
        ("<input id=field>", "field.oninput=()=>queueMicrotask(()=>{field.value=field.value.toUpperCase()})"),
        ("<input id=field>", "field.oninput=()=>setTimeout(()=>{field.value=field.value.toUpperCase()})"),
    ] {
        let fixture = fixture(body, script).await;
        let page = distant.browser.new_page(&fixture.url).await.unwrap();
        typing(&page, text).await.unwrap();
        // Whether a timer runs before the keyup is up to Chrome either way.
        let log = if script.contains("setTimeout") {
            "seen.map(e=>e.replace(/^(keyup:.:field).*/,'$1'))"
        } else {
            "seen"
        };
        let far: Vec<String> = page.eval(log).await.unwrap();

        // The slow way: one character at a time, each after its answer and
        // whatever timer the page set.
        let near = distant.owner.new_page(&fixture.url).await.unwrap();
        for ch in text.chars() {
            typing(&near, &ch.to_string()).await.unwrap();
            near.eval::<()>("new Promise(done=>setTimeout(()=>setTimeout(()=>done(null))))").await.unwrap();
        }
        let expected: Vec<String> = near.eval(log).await.unwrap();
        assert_eq!(far, expected, "{body} {script}");
        distant.owner.close_tab(near.target_id()).await.unwrap();
        distant.browser.close_tab(page.target_id()).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn keys_on_their_way_stop_when_the_target_stops_taking_them() {
    let distant = Distant::start().await;
    for (body, react) in [
        ("<input id=other>", "other.focus()"),
        ("<input id=other>", "setTimeout(()=>other.focus())"),
        ("<input id=other>", "field.blur()"),
        ("<input id=other>", "field.readOnly=true"),
        ("<input id=other>", "field.disabled=true"),
        ("<input id=other>", "{const old=field;const copy=old.cloneNode();copy.value='abc';old.replaceWith(copy);copy.focus()}"),
        // The page's own listener sits ahead of the guard's.
        ("<input id=other>", "other.focus();window.ahead"),
        // A frame, there from the start or not.
        ("<iframe id=frame srcdoc='<input id=other>'></iframe>", "frame.contentDocument.getElementById('other').focus()"),
        ("", "{const frame=document.createElement('iframe');frame.id='frame';document.body.append(frame);frame.contentDocument.body.innerHTML='<input id=other>';frame.contentDocument.getElementById('other').focus()}"),
    ] {
        let fixture = HttpFixture::start(move |_| async move {
            let ahead = if react.contains("ahead") {
                "window.addEventListener('keydown',e=>seen.push('keydown:'+e.key),true);"
            } else {
                ""
            };
            Response::html(&format!(
                "<input id=field>{body}<script>{LOG}{ahead}field.addEventListener('input',()=>{{if(field.value.length===3){react}}})</script>"
            ))
        })
        .await;
        let page = distant.browser.new_page(&fixture.url).await.unwrap();
        let error = typing(&page, "abcdefghijklmnop").await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::ActionabilityChanged, "{react}: {error}");
        assert_eq!(value(&page, "field").await, "abc", "{react}");
        let other: String = page
            .eval("(globalThis.frame?.contentDocument??document).getElementById('other').value")
            .await
            .unwrap();
        assert_eq!(other, "", "{react}");
        let late: Vec<String> = page
            .eval("seen.filter(e=>/^key(down|press):[^abc]/.test(e))")
            .await
            .unwrap();
        assert!(late.is_empty(), "{react}: {late:?}");
        // The guard is gone: the next keys arrive. A frame has the focus the
        // page gave it.
        let framed: bool = page
            .eval("globalThis.frame?.contentDocument.hasFocus() ?? true")
            .await
            .unwrap();
        assert!(framed, "{react}");
        page.eval("(globalThis.frame?.contentDocument??document).getElementById('other').focus()").discard().await.unwrap();
        page.act(Action::press_key("y")).await.unwrap();
        let other: String = page
            .eval("(globalThis.frame?.contentDocument??document).getElementById('other').value")
            .await
            .unwrap();
        assert!(other.ends_with('y'), "{react}: {other}");
        page.eval("field.readOnly=field.disabled=false;field.value='';field.focus()").discard().await.unwrap();
        page.act(Action::press_key("z")).await.unwrap();
        assert_eq!(value(&page, "field").await, "z", "{react}");
        distant.browser.close_tab(page.target_id()).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn a_page_that_hands_focus_back_gets_the_whole_text() {
    let distant = Distant::start().await;
    let fixture = fixture(
        "<input id=field><input id=other>",
        "field.oninput=()=>{if(field.value.length===3){other.focus();setTimeout(()=>field.focus(),40)}}",
    )
    .await;
    let page = distant.browser.new_page(&fixture.url).await.unwrap();
    typing(&page, "abcdefghijklmnop").await.unwrap();
    assert_eq!(value(&page, "field").await, "abcdefghijklmnop");
    assert_eq!(value(&page, "other").await, "");
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn keys_on_their_way_do_not_reach_the_next_document() {
    let distant = Distant::start().await;
    let fixture = fixture(
        "<input id=field>",
        "field.oninput=()=>{if(field.value.length===3)location='/next'}",
    )
    .await;
    let page = distant.browser.new_page(&fixture.url).await.unwrap();
    let error = typing(&page, "abcdefghijklmnopqrstuvwxyz")
        .await
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetStale, "{error}");
    // Typed into the new page at once: none of the old keys, all of the new.
    page.act(Action::type_text("#next", "new")).await.unwrap();
    assert_eq!(value(&page, "next").await, "new");
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn keys_on_their_way_do_not_reach_a_new_frame_of_another_site() {
    let distant = Distant::start().await;
    let fixture = HttpFixture::start(|request| async move {
        if request.target == "/frame" {
            return Response::html("<input id=next><script>next.focus()</script>");
        }
        Response::html(&format!("<input id=field><script>{LOG}field.oninput=()=>{{if(field.value.length===3){{const frame=document.createElement('iframe');frame.src='http://localhost:'+location.port+'/frame';frame.onload=()=>frame.focus();document.body.append(frame);frame.focus()}}}}</script>"))
    })
    .await;
    let page = distant.browser.new_page(&fixture.url).await.unwrap();
    let error = typing(&page, "abcdefghijklmnopqrstuvwxyz")
        .await
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::ActionabilityChanged, "{error}");
    assert_eq!(value(&page, "field").await, "abc");
    let frames = page.frames().await.unwrap();
    let frame = frames.iter().find(|f| f.info.url.ends_with("/frame"));
    // The frame has the focus the page gave it.
    let read = json!({"expression": "[next.value, document.hasFocus()].join()"});
    let read = frame.unwrap().session().send("Runtime.evaluate", &read);
    let state: Value = read.await.unwrap();
    assert_eq!(state["result"]["value"], ",true");
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn a_dialog_another_client_answers_at_once_leaves_a_prefix_in_the_field() {
    let distant = Distant::start().await;
    let fixture = fixture(
        "<input id=field><input id=other>",
        "field.oninput=()=>{if(field.value.length===3)alert('x')}",
    )
    .await;
    let page = distant.browser.new_page(&fixture.url).await.unwrap();
    let near = distant.owner.attach_page(page.target_id()).await.unwrap();
    let answer = tokio::spawn(async move {
        while near.dialog().is_none() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        near.handle_dialog(DialogResponse::Accept).await.unwrap();
        near
    });
    let text = "abcdefghijklmnopqrstuvwxyz";
    let receipt = typing(&page, text).await.unwrap();
    drop(answer.await.unwrap());
    assert!(receipt.dialog.is_some(), "{receipt:?}");
    while page.dialog().is_some() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Admitted behind the keys that were on their way.
    page.act(Action::press_key("0")).await.unwrap();
    let typed = value(&page, "field").await;
    let typed = typed.strip_suffix('0').unwrap();
    assert!(typed.len() >= 3 && text.starts_with(typed), "{typed}");
    assert_eq!(value(&page, "other").await, "");
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn keys_on_their_way_are_not_typed_after_a_dialog() {
    let distant = Distant::start().await;
    for open in ["alert('x')", "setTimeout(()=>alert('x'))"] {
        let fixture = HttpFixture::start(move |_| async move {
            Response::html(&format!("<input id=field><script>{LOG}field.oninput=()=>{{if(field.value.length===3){open}}}</script>"))
        })
        .await;
        let page = distant.browser.new_page(&fixture.url).await.unwrap();
        let receipt = typing(&page, "abcdefghijklmnop").await.unwrap();
        assert!(receipt.dialog.is_some(), "{receipt:?}");
        page.handle_dialog(DialogResponse::Accept).await.unwrap();
        page.act(Action::press_key("z")).await.unwrap();
        assert_eq!(value(&page, "field").await, "abcz", "{open}");
        distant.browser.close_tab(page.target_id()).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn a_connection_dropped_while_typing_leaves_a_prefix_and_a_usable_page() {
    let distant = Distant::start().await;
    let fixture = fixture("<input id=field><input id=other>", "").await;
    let page = distant.browser.new_page(&fixture.url).await.unwrap();
    let text = "the quick brown fox jumps over the lazy dog ".repeat(4);
    let typing = tokio::spawn(typing(&page, &text).into_future());
    distant.relay.sent(30).await;
    distant.relay.cut();
    let error = typing.await.unwrap().unwrap_err();
    assert!(error.to_string().contains("Transport error"), "{error}");

    let tabs = distant.owner.tabs().await.unwrap();
    let tab = tabs.iter().find(|tab| tab.url == fixture.url).unwrap();
    let page = distant.owner.attach_page(&tab.id).await.unwrap();
    let typed = value(&page, "field").await;
    assert!(!typed.is_empty() && text.starts_with(&typed), "{typed}");
    // The guard left behind lets go: whoever uses the page next may lose keys
    // for ten seconds if it had just dropped one, and not for longer.
    page.eval("field.value='';field.focus()")
        .discard()
        .await
        .unwrap();
    let mut presses = 0;
    while value(&page, "field").await.is_empty() {
        presses += 1;
        assert!(presses < 60, "keys are still dropped");
        page.act(Action::press_key("z")).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(value(&page, "field").await, "z");
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn an_action_that_runs_out_of_time_stops_typing_and_leaves_no_guard() {
    let distant = Distant::start().await;
    let fixture = fixture("<input id=field>", "").await;
    let page = distant.browser.new_page(&fixture.url).await.unwrap();
    // Cut off while it sets up, while it types, and while it finishes.
    for timeout in [700, 1000, 1400, 2000] {
        let error = typing(&page, &"x".repeat(200))
            .timeout(Duration::from_millis(timeout))
            .await
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::ActionTimeout, "{error}");
        // Admitted once the keys ahead of it have been answered.
        page.act(Action::press_key("z")).await.unwrap();
        let typed = value(&page, "field").await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            value(&page, "field").await,
            typed,
            "typed after {timeout}ms"
        );
        page.goto(format!("{}next", fixture.url)).await.unwrap();
        page.act(Action::type_text("#next", "ab")).await.unwrap();
        assert_eq!(value(&page, "next").await, "ab", "after {timeout}ms");
        page.goto(&fixture.url).await.unwrap();
    }
}
