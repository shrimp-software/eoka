//! Where a press lands on targets whose middle does not take it: links that
//! wrap, controls under or behind their own label, custom elements.

use std::time::Duration;

use crate::support::{self, HttpFixture, Response};
use eoka::{
    ActionOutcome, ActionReceipt, Browser, DispatchState, Error, ErrorCode, Expectation,
    LocatorSpec, Page,
};

#[derive(Clone, Copy, PartialEq)]
enum Do {
    Click,
    DoubleClick,
    Hover,
    Fill,
    Type,
}

/// What to do to `#t`, on which markup, and what the page logs of it.
type Case = (&'static str, Do, &'static str, &'static str);

/// Logs what trusted input did: whether `#t` is checked, or else its value,
/// `hit` when an event reached it, and `LINK` when a press went to an `<a>`
/// that is not `#t`.
const PAGE: &str = "<!doctype html><meta charset=utf-8><style>
body{margin:20px;font:16px/20px monospace} label{position:relative}
.box{display:inline-block;width:40px;height:20px;background:#ccc}
.over{position:absolute;inset:0} .wrap{position:relative;display:inline-block}
</style>BODY<p id=log></p><script>
const show=e=>{if(!e.isTrusted)return;const t=document.getElementById('t');
if(e.type==='click'&&e.target.closest('a'))e.preventDefault();
if(e.type==='click'&&e.target.closest('a:not(#t)')){log.textContent='LINK';return}
if(t.type==='checkbox'||t.type==='radio'){if(e.type==='change')log.textContent=t.checked?'on':'off'}
else if(e.type==='input')log.textContent=t.value;
else if(e.type===EVENT&&e.composedPath().includes(t))log.textContent='hit'};
for(const n of ['click','dblclick','mouseover','input','change'])addEventListener(n,show,true)</script>";

const WRAPPED: &str =
    "<p style='width:200px'>aaaaaaaaaaaaaaa <a id=t href='/x'>bbb ccc</a> ddd</p>";
const CAPTION: &str =
    "<div class=wrap><input id=t><label for=t class=over>Email address</label></div>";

/// A drop-down like Ant Design's: `VALUE` lies over the input, and a press
/// anywhere in the box opens the list and focuses the input.
macro_rules! widget {
    ($value:literal) => {
        widget!($value, "")
    };
    ($value:literal, $more:literal) => {
        concat!(
            "<style>#b{position:relative;width:200px;height:30px;cursor:pointer} #t{width:180px;height:26px;cursor:inherit}
            .v{position:absolute;left:0;top:0;width:200px;height:30px;line-height:30px}</style>",
            "<div id=b onmousedown='event.preventDefault();t.focus()' onclick='log.textContent=\"open\"'>",
            "<input id=t role=combobox>",
            $value,
            "</div>",
            $more
        )
    };
}

const WORK: [Case; 29] = [
    ("drop-down under its value", Do::Click, widget!("<span class=v>Banana</span>"), "open"),
    ("drop-down under its value, fill", Do::Fill, widget!("<span class=v>Banana</span>"), "ab"),
    ("drop-down under its value, type", Do::Type, widget!("<span class=v>Banana</span>"), "ab"),
    ("drop-down under a nested value", Do::Click, widget!("<div class=v><span>A value that reaches past the middle</span></div>"), "open"),
    ("drop-down whose box takes the press", Do::Click, widget!("<style>#t{pointer-events:none}</style><input type=hidden value=Banana>"), "open"),
    ("drop-down in a box without a height", Do::Click, widget!("<style>#b{height:0}</style><span class=v>Banana</span>"), "open"),
    ("wrapped link", Do::Click, WRAPPED, "hit"),
    ("wrapped link, double", Do::DoubleClick, WRAPPED, "hit"),
    ("wrapped link, hover", Do::Hover, WRAPPED, "hit"),
    ("field under its label, fill", Do::Fill, CAPTION, "ab"),
    ("field under its label, type", Do::Type, CAPTION, "ab"),
    ("checkbox under its label", Do::Click, "<div class=wrap><input type=checkbox id=t><label for=t class=over></label></div>", "on"),
    ("radio under a piece of its label", Do::Click, "<label class=wrap><input type=radio id=t><span class=over></span>Red</label>", "on"),
    ("custom element", Do::Click, "<x-b id=t></x-b><script>t.attachShadow({mode:'open'}).innerHTML='<button>Go</button>'</script>", "hit"),
    ("custom element, hover", Do::Hover, "<x-b id=t></x-b><script>t.attachShadow({mode:'open'}).innerHTML='<button>Go</button>'</script>", "hit"),
    ("0x0 and transparent", Do::Click, "<label>Pro <input type=checkbox id=t style='position:absolute;opacity:0;width:0;height:0'><span class=box></span></label>", "on"),
    ("screen reader only", Do::Click, "<label>Pro <input type=checkbox id=t style='position:absolute;width:1px;height:1px;margin:-1px;overflow:hidden;clip:rect(0,0,0,0)'><span class=box></span></label>", "on"),
    ("transparent and behind", Do::Click, "<label>Pro <input type=checkbox id=t style='position:absolute;z-index:-1;opacity:0'><span class=box></span></label>", "on"),
    ("clipped, label beside it", Do::Click, "<input type=radio id=t style='position:absolute;clip:rect(0,0,0,0);pointer-events:none'><label for=t role=button>Pro</label>", "on"),
    ("display none", Do::Click, "<label>Pro <input type=checkbox id=t style='display:none'><span class=box></span></label>", "on"),
    ("display none, far down", Do::Click, "<div style='height:2500px'></div><label>Pro <input type=checkbox id=t style='display:none'></label><div style='height:2500px'></div>", "on"),
    ("off screen", Do::Click, "<label>Pro <input type=checkbox id=t style='position:absolute;left:-9999px'></label>", "on"),
    ("label without a size", Do::Click, "<label><input type=checkbox id=t hidden><span class=box style='position:absolute'></span></label><br><br>", "on"),
    ("link in the label", Do::Click, "<label><input type=checkbox id=t hidden>I agree to the <a href='/x'>terms and conditions of sale</a></label>", "on"),
    ("only a link and a drawn box", Do::Click, "<label><input type=checkbox id=t hidden><span class=box style='width:20px'></span><a href='/x'>Terms and conditions of sale</a></label>", "on"),
    ("button in the label", Do::Click, "<label><input type=checkbox id=t hidden>News <button type=button style='width:300px'>What is this?</button></label>", "on"),
    ("second label shows", Do::Click, "<label for=t hidden>A</label><input type=checkbox id=t hidden><label for=t>B</label>", "on"),
    ("transparent and on top", Do::Click, "<span class=wrap><input type=checkbox id=t style='position:absolute;inset:0;opacity:0;z-index:1'><span class=box></span></span>", "on"),
    ("plain", Do::Click, "<label><input type=checkbox id=t>Pro</label>", "on"),
];

const COVER: &str = "<div style='position:fixed;inset:0;background:#fff;z-index:9'></div>";

const REFUSED: [Case; 38] = [
    ("covered link", Do::Click, WRAPPED, COVER),
    ("covered checkbox", Do::Click, "<label><input type=checkbox id=t>Pro</label>", COVER),
    ("only the checkbox covered", Do::Click, "<div class=wrap><input type=checkbox id=t><i class=over></i></div><label for=t>Pro</label>", ""),
    ("covered label", Do::Click, "<label><input type=checkbox id=t hidden>Pro</label>", COVER),
    ("another control's label", Do::Fill, "<div class=wrap><input id=t><label for=u class=over>Other</label></div><input id=u>", ""),
    ("link in the label over it", Do::Click, "<div class=wrap><input type=checkbox id=t><label for=t class=over><a href='/x' class=over></a></label></div>", ""),
    ("label is all link", Do::Click, "<label><input type=checkbox id=t hidden><a href='/x'><b>Terms</b></a></label>", ""),
    ("disabled", Do::Click, "<label><input type=checkbox id=t hidden disabled>Pro</label>", ""),
    ("disabled group", Do::Click, "<fieldset disabled><label><input type=checkbox id=t hidden>Pro</label></fieldset>", ""),
    ("hidden label", Do::Click, "<label style='opacity:0'><input type=checkbox id=t hidden>Pro</label>", ""),
    ("drop-down under its label", Do::Click, "<div class=wrap><select id=t><option>A</select><label for=t class=over></label></div>", ""),
    ("drop-down, dialog", Do::Click, widget!("<span class=v>Banana</span>"), COVER),
    ("drop-down, dialog, fill", Do::Fill, widget!("<span class=v>Banana</span>"), COVER),
    ("drop-down, clear dialog with text", Do::Click, widget!("<span class=v>Banana</span>"), "<div style='position:fixed;inset:0;cursor:pointer;z-index:9'>Accept all cookies</div>"),
    ("drop-down, banner", Do::Click, widget!("<span class=v>Banana</span>"), "<div style='position:absolute;left:0;top:0;width:100%;height:80px;background:#fff;z-index:9'>We use cookies</div>"),
    ("drop-down, clear banner beside it", Do::Click, widget!("<span class=v>Banana</span>"), "<div style='position:absolute;left:0;top:20px;width:300px;height:30px;z-index:9'>We use cookies</div>"),
    ("drop-down, sticky header in its box", Do::Click, widget!("<span class=v style='position:sticky;margin-top:-30px;display:block'>Shop</span>"), ""),
    ("drop-down, fixed text in its box", Do::Click, widget!("<span class=v style='position:fixed;left:20px;top:20px'>Shop</span>"), ""),
    ("drop-down, another field", Do::Click, widget!("<input class=v value=Banana>"), ""),
    ("drop-down, another field beside the text", Do::Click, widget!("<span class=v>Banana</span><input style='position:absolute;left:300px'>"), ""),
    ("drop-down, text of an outer box", Do::Click, widget!("", "<style>body{cursor:pointer}</style><button>Other</button><span class=v style='left:20px;top:20px'>Banana</span>"), ""),
    ("drop-down, clear button", Do::Click, widget!("<button class=v>Clear</button>"), ""),
    ("drop-down, clear button beside the text", Do::Click, widget!("<span class=v>Banana</span><button style='position:absolute;left:210px'>x</button>"), ""),
    ("drop-down, clear with a role", Do::Click, widget!("<span class=v role=button>Clear</span>"), ""),
    ("drop-down, clear with a tabindex", Do::Click, widget!("<span class=v tabindex=-1>Clear</span>"), ""),
    ("drop-down, clear with a handler", Do::Click, widget!("<span class=v onclick=''>Clear</span>"), ""),
    ("drop-down, clear in small letters", Do::Click, widget!("<span class=v style='left:80px;width:40px'>Clear</span>"), ""),
    ("drop-down, clear with its own cursor", Do::Click, widget!("<style>#b{cursor:text}</style><span class=v style='cursor:pointer'>Clear</span>"), ""),
    ("drop-down, clear sign", Do::Click, widget!("<span class=v>&times;</span>"), ""),
    ("drop-down, clear icon", Do::Click, widget!("<i class=v>close</i>"), ""),
    ("drop-down, clear drawing", Do::Click, widget!("<span class=v>Clear<svg width=9 height=9></svg></span>"), ""),
    ("drop-down, tag", Do::Click, widget!("<span class=v style='background:#eee'>Banana</span>"), ""),
    ("drop-down, text in a tag", Do::Click, widget!("<span class=v style='border:1px solid'><span>A value that reaches past the middle</span></span>"), ""),
    ("drop-down, its open list", Do::Click, widget!("<div class=v role=listbox><div role=option>Banana</div></div>"), ""),
    ("drop-down, its open list without roles", Do::Click, widget!("<div class=v style='height:200px'>Banana</div>"), ""),
    ("drop-down, empty cover", Do::Click, widget!("<span class=v></span>"), ""),
    ("drop-down, text nobody sees", Do::Click, widget!("<span class=v style='opacity:0'>Banana</span>"), ""),
    ("text field, not a drop-down", Do::Click, "<div class=wrap style='cursor:pointer'><input id=t><span class=over>Banana</span></div>", ""),
];

/// `/work/N` and `/refused/N` are the cases; `/in/HOST/PATH` holds one in an
/// iframe.
async fn fixture() -> HttpFixture {
    HttpFixture::start(|request| async move {
        let parts: Vec<&str> = request.target.split('/').skip(1).collect();
        let case = |cases: &[Case], extra: bool, index: &str| {
            let (_, action, body, cover) = cases[index.parse::<usize>().unwrap()];
            let event = match action {
                Do::DoubleClick => "'dblclick'",
                Do::Hover => "'mouseover'",
                _ => "'click'",
            };
            let cover = if extra { cover } else { "" };
            PAGE.replace("BODY", &format!("{body}{cover}"))
                .replace("EVENT", event)
        };
        Response::html(&match parts.as_slice() {
            ["work", index] => case(&WORK, false, index),
            ["refused", index] => case(&REFUSED, true, index),
            ["in", host, rest @ ..] => {
                let port = request.headers["host"].rsplit(':').next().unwrap();
                let path = rest.join("/");
                format!("<iframe src='http://{host}:{port}/{path}' style='width:600px;height:300px'></iframe>")
            }
            _ => String::new(),
        })
    })
    .await
}

/// `css` on the page, or in its iframe once that has loaded.
async fn target(page: &Page, css: &str, framed: bool) -> LocatorSpec {
    if !framed {
        return LocatorSpec::css(css);
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let frames = page.frames().await.unwrap();
        if let Some(frame) = frames
            .iter()
            .find(|frame| frame.info.url.contains("/work/") && !frame.info.url.contains("/in/"))
        {
            return LocatorSpec::css(css).in_frame(&frame.info.id);
        }
        assert!(std::time::Instant::now() < deadline, "no iframe");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn act(
    page: &Page,
    action: Do,
    target: LocatorSpec,
    expect: Option<Expectation>,
    timeout: Duration,
) -> Result<ActionReceipt, Error> {
    let locator = page.locator(target);
    let call = match action {
        Do::Click => locator.click(),
        Do::DoubleClick => locator.double_click(),
        Do::Hover => locator.hover(),
        Do::Fill => locator.fill("ab").human(),
        Do::Type => locator.type_text("ab").human(),
    };
    let call = call.timeout(timeout);
    match expect {
        Some(expect) => call.expect(expect).await,
        None => call.await,
    }
}

async fn works(browser: &Browser, fixture: &HttpFixture, host: Option<&str>) {
    let page = browser.new_blank_page().await.unwrap();
    for (index, (name, action, _, log)) in WORK.into_iter().enumerate() {
        let inner = format!("work/{index}");
        let path = host.map_or(inner.clone(), |host| format!("in/{host}/{inner}"));
        page.goto(format!("{}{path}", fixture.url)).await.unwrap();
        let expect = Expectation::text(target(&page, "#log", host.is_some()).await, log);
        let target = target(&page, "#t", host.is_some()).await;
        let receipt = act(&page, action, target, Some(expect), Duration::from_secs(20)).await;
        let receipt = receipt.unwrap_or_else(|error| panic!("{name} in {host:?}: {error}"));
        assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete, "{name}");
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_press_goes_where_the_target_takes_it() {
    let fixture = fixture().await;
    for mode in [eoka::Mode::Plain, eoka::Mode::default()] {
        let browser = support::launch(|c| c.mode = mode).await;
        works(&browser, &fixture, None).await;
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_press_goes_where_a_target_in_an_iframe_takes_it() {
    let fixture = fixture().await;
    let browser = support::site_isolated_browser().await;
    works(&browser, &fixture, Some("127.0.0.1")).await;
    works(&browser, &fixture, Some("other.test")).await;
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_press_is_refused_where_something_else_would_take_it() {
    let fixture = fixture().await;
    for mode in [eoka::Mode::Plain, eoka::Mode::default()] {
        let browser = support::launch(|c| c.mode = mode).await;
        let page = browser.new_blank_page().await.unwrap();
        for (index, (name, action, ..)) in REFUSED.into_iter().enumerate() {
            page.goto(format!("{}refused/{index}", fixture.url))
                .await
                .unwrap();
            let timeout = Duration::from_millis(700);
            let error = act(&page, action, LocatorSpec::css("#t"), None, timeout)
                .await
                .expect_err(name);
            assert_eq!(error.code(), ErrorCode::ActionTimeout, "{name}: {error}");
            assert!(
                error
                    .receipt()
                    .is_none_or(|receipt| receipt.dispatch == DispatchState::NotSent
                        || receipt.outcome == ActionOutcome::NotDispatched),
                "{name}: {error}"
            );
            let log: String = page.eval("log.textContent").await.unwrap();
            assert_eq!(log, "", "{name}");
        }
        browser.close().await.unwrap();
    }
}

/// A slider under its own thumb, as Material UI draws it. A script sets its
/// value, so nothing has to reach it.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_native_control_is_filled_under_what_is_drawn_over_it() {
    for mode in [eoka::Mode::Plain, eoka::Mode::default()] {
        let browser = support::launch(|c| c.mode = mode).await;
        let page = browser.new_blank_page().await.unwrap();
        for (kind, value) in [
            ("range", "70"),
            ("date", "2026-12-28"),
            ("color", "#ff8800"),
        ] {
            page.eval(&format!("document.body.innerHTML=\"<div style='position:relative;width:200px;height:30px'><input id=t type={kind} style='width:200px;height:30px;opacity:0'><span style='position:absolute;inset:0;background:#ccc'></span></div>\""))
                .discard()
                .await
                .unwrap();
            let fill = page.locator("#t").fill(value).human();
            let receipt = fill.timeout(Duration::from_secs(10)).await.unwrap();
            assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete, "{kind}");
        }
        browser.close().await.unwrap();
    }
}
