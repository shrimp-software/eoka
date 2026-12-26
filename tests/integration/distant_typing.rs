//! Sequential typing into a browser far away: characters go out on a clock
//! instead of waiting for each answer, and a guard in the page keeps them in
//! the field they were typed for. Each scenario has the page do something
//! about the third character while the next ones are on their way.

use crate::support::{self, HttpFixture, Relay, Response};
use eoka::{Action, Browser, DialogResponse, ErrorCode, InputMode, LocatorSpec, Page};
use std::future::IntoFuture;
use std::time::{Duration, Instant};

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
        let owner = support::browser_with(|c| c.mode = eoka::Mode::Plain).await;
        let address = owner.endpoint().unwrap().split('/').nth(2).unwrap();
        let relay = Relay::start(address.to_owned(), DELAY).await;
        let browser = Browser::connect(relay.port).await.unwrap();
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
async fn a_distant_page_sees_the_same_keys_in_the_same_order_much_sooner() {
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
        let started = Instant::now();
        typing(&page, text).await.unwrap();
        // One at a time, each character takes three round trips.
        let one_at_a_time = DELAY * 2 * 3 * u32::try_from(text.len()).unwrap();
        assert!(started.elapsed() < one_at_a_time / 2, "{:?}", started.elapsed());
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
        // The guard is gone: the next keys arrive.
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
    let started = Instant::now();
    let typing = tokio::spawn(typing(&page, &text).into_future());
    tokio::time::sleep(Duration::from_millis(2500)).await;
    distant.relay.cut();
    let error = typing.await.unwrap().unwrap_err();
    assert!(error.to_string().contains("Transport error"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(4));

    let tabs = distant.owner.tabs().await.unwrap();
    let tab = tabs.iter().find(|tab| tab.url == fixture.url).unwrap();
    let page = distant.owner.attach_page(&tab.id).await.unwrap();
    let typed = value(&page, "field").await;
    assert!(!typed.is_empty() && text.starts_with(&typed), "{typed}");
    // Whoever uses the page next is not held up by the guard left behind.
    page.eval("field.value='';field.focus()")
        .discard()
        .await
        .unwrap();
    page.act(Action::press_key("z")).await.unwrap();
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
