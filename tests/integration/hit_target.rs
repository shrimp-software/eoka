//! Where a press lands on targets whose middle does not take it: links that
//! wrap, controls under or behind their own label, custom elements.

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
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

const WORK: [Case; 23] = [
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

const REFUSED: [Case; 11] = [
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

/// Every `step`th case works.
async fn works(browser: &Browser, fixture: &HttpFixture, host: Option<&str>, step: usize) {
    let page = browser.new_blank_page().await.unwrap();
    for (index, (name, action, _, log)) in WORK.into_iter().enumerate().step_by(step) {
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
        works(&browser, &fixture, None, 1).await;
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_press_goes_where_a_target_in_an_iframe_takes_it() {
    let fixture = fixture().await;
    let browser = support::site_isolated_browser().await;
    works(&browser, &fixture, Some("127.0.0.1"), 4).await;
    works(&browser, &fixture, Some("other.test"), 1).await;
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_press_is_refused_where_something_else_would_take_it() {
    let fixture = fixture().await;
    let browser = support::browser().await;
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

/// A slider under its own thumb, as Material UI draws it. A script sets its
/// value, so nothing has to reach it.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_native_control_is_filled_under_what_is_drawn_over_it() {
    let browser = support::browser().await;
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

/// Changes the page after the press and before the release.
struct WhileHeld {
    page: Page,
    script: &'static str,
    sent: AtomicUsize,
}

impl eoka::DispatchObserver for WhileHeld {
    fn before_dispatch(&self, phase: eoka::DispatchPhase) -> eoka::ObserverFuture<'_> {
        let input = phase == eoka::DispatchPhase::Input;
        let release = input && self.sent.fetch_add(1, Ordering::SeqCst) == 1;
        Box::pin(async move {
            if release {
                self.page.eval::<()>(self.script).discard().await.unwrap();
            }
            Ok(())
        })
    }
}

/// A person holds the button for a moment, in which a live list may be built
/// anew: the release then hits another element, and Chrome makes no click.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_click_whose_target_is_replaced_before_the_release_is_no_success() {
    let server = HttpFixture::html(
        "<ul id=list></ul><p id=msg></p><script>
            var clicks = 0, presses = 0;
            function build() { list.innerHTML = '<li><button class=row>Row</button></li>'; }
            onclick = () => { clicks++; };
            onmousedown = () => { presses++; if (location.hash) build(); };
            onmouseup = () => { msg.textContent = 'Released'; };
            build();
        </script>",
    )
    .await;
    let browser = support::browser().await;
    let click = async |hash: &str, script, expect: Option<Expectation>| {
        let page = browser
            .new_page(&format!("{}{hash}", server.url))
            .await
            .unwrap();
        let mut options = eoka::ActionOptions::default();
        options.expect = expect;
        options.observer = Some(Arc::new(WhileHeld {
            page: page.clone(),
            script,
            sent: AtomicUsize::new(0),
        }));
        let clicked = page.locator("button").click().options(options).await;
        let counts = page.eval::<String>("`${presses} ${clicks}`").await.unwrap();
        (clicked, counts)
    };

    let (clicked, counts) = click("", "build()", None).await;
    assert_eq!(counts, "1 0");
    let error = clicked.unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetStale, "{error}");
    assert!(!error.is_retryable());

    // What the caller expects decides, if anything.
    let released = Expectation::text("#msg", "Released");
    let (clicked, counts) = click("", "build()", Some(released)).await;
    assert_eq!(counts, "1 0");
    clicked.unwrap();

    // Nothing is lost where the press itself did it, where the target goes for
    // good, as a menu's entry does, or where only its surroundings change.
    for (hash, script, counts) in [
        ("#press", "", "1 0"),
        ("", "list.innerHTML = ''", "1 0"),
        ("", "list.append('Row 2')", "1 1"),
    ] {
        let (clicked, counted) = click(hash, script, None).await;
        clicked.unwrap_or_else(|error| panic!("{hash} {script}: {error}"));
        assert_eq!(counted, counts, "{hash} {script}");
    }
    browser.close().await.unwrap();
}

/// Drawings whose labels let the pointer through. Every press is noted with
/// the `id` of what took it.
const DRAWING: &str = "<!doctype html><style>text{pointer-events:none;font:16px sans-serif}svg{display:block}</style>
<svg width=700 height=420>
  <g><g id=node><rect id=box x=10 y=10 width=120 height=40 fill=#ddd />
    <g id=icon><rect id=shade x=10 y=10 width=20 height=40 fill=#bbb /></g>
    <g><text x=40 y=35>Inject</text></g></g>
    <g id=covered><rect id=under x=10 y=70 width=120 height=40 fill=#ddd /><text x=40 y=95>Covered</text></g>
    <g id=other><rect id=over x=20 y=60 width=100 height=60 fill=#dcc /></g>
    <g id=topped><rect id=below x=10 y=130 width=120 height=40 fill=#ddd /><text x=40 y=155>Topped</text>
      <rect id=badge x=30 y=135 width=90 height=30 fill=#cdc /></g>
  </g>
  <g id=canvas><rect id=back x=200 y=0 width=480 height=400 fill=#eef />
    <circle id=one cx=220 cy=30 r=10 /><text x=240 y=35>Beside</text>
    <circle id=two cx=220 cy=80 r=10 /><text x=240 y=85>Second</text>
    <g id=shapes><rect id=apart x=220 y=120 width=120 height=40 fill=#ddd /></g>
    <g id=labels><text x=240 y=145>Layered</text><text x=240 y=200>Loose</text></g>
  </g>
</svg><svg width=300 height=60><g><rect id=paper width=300 height=60 fill=#efe /><g><circle cx=20 cy=30 r=10 /></g><text x=40 y=35>Lonely</text></g></svg><p id=log></p>
<script>for (const type of ['click', 'dblclick']) addEventListener(type, e => log.append(`${type}:${e.target.id} `));</script>";

// Regression: a label that leaves the pointer to the shape it is written on was
// refused as covered by that shape.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_label_in_a_drawing_is_pressed_through_its_own_shape_only() {
    let server = HttpFixture::html(DRAWING).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let label = |text: &str| page.locator(eoka::LocatorSpec::text(text));
    label("Inject")
        .double_click()
        .expect(Expectation::text_contains("#log", "dblclick:box"))
        .await
        .unwrap();
    label("Inject").hover().await.unwrap();
    // Another object lies there, or the label may not belong to the shape.
    for text in [
        "Covered", "Topped", "Beside", "Second", "Layered", "Loose", "Lonely",
    ] {
        // Half a second goes to waiting for a control with the text.
        let error = label(text)
            .click()
            .timeout(Duration::from_millis(1500))
            .await
            .unwrap_err();
        let receipt = error.receipt().unwrap();
        assert_eq!(receipt.dispatch, eoka::DispatchState::NotSent, "{text}");
        assert!(error.to_string().contains("covered by"), "{text}: {error}");
    }
    let log = page.eval::<String>("log.textContent").await.unwrap();
    assert_eq!(log.trim(), "click:box click:box dblclick:box");
    browser.close().await.unwrap();
}

/// A chart's legend, whose entries are pressed through shapes that paint nothing.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_label_is_pressed_through_a_clear_shape_laid_over_it_alone() {
    let server = HttpFixture::html(
        "<!doctype html><style>text{font:16px sans-serif}svg{display:block}</style>
<div><svg width=600 height=200><g id=legend>
  <g><text x=300 y=30>North</text><g><rect id=north x=280 y=10 width=120 height=30 style='fill:#000;fill-opacity:0'/></g></g>
  <g><g><text x=300 y=70 pointer-events=none>South</text></g><path id=south d='M280 50h120v30h-120z' fill=none stroke=red stroke-opacity=0 pointer-events=all /></g>
  <g><text x=300 y=110>West</text><rect id=west x=280 y=90 width=120 height=30 fill=#ccc /></g>
  <g><text x=300 y=150>East</text><text x=20 y=150>Total</text><rect id=both x=0 y=130 width=400 height=30 opacity=0 /></g>
</g></svg></div>
<div><svg width=600 height=100><g><text x=300 y=30>Title</text><rect id=brush width=600 height=100 opacity=0 /></g></svg></div>
<p id=log></p><script>onclick = e => log.append(e.target.id + ' ')</script>",
    )
    .await;
    let browser = crate::support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    for text in ["North", "South"] {
        page.locator(LocatorSpec::text(text)).click().await.unwrap();
    }
    // Under a painted shape, or one that is not the label's alone.
    for text in ["West", "East", "Title"] {
        let error = page
            .locator(LocatorSpec::text(text))
            .click()
            .timeout(Duration::from_millis(1500))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("covered by"), "{text}: {error}");
        assert_eq!(error.receipt().unwrap().dispatch, DispatchState::NotSent);
    }
    page.wait_until(Expectation::text("#log", "north south"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

/// Areas of all shapes. `#first` lies over the middle of `#behind`, and
/// `#slash` is thin and far from the middle of its box. The image is drawn at
/// 60%, and it is larger than the scroller it is in, whose end shows `#low`.
const IMAGE_MAP: &str = "<!doctype html><style>img{display:block;padding:11px;border:7px solid;transform:scale(.6);transform-origin:0 0}</style>
<map name=plan><area id=square coords='10,10,110,90' href=#1 alt=Square>
  <area id=round shape=circle coords=300,80,50 href=#2 alt=Round>
  <area id=slash shape=poly coords='20,150,30,150,30,380,150,380,150,390,20,390' href=#3 alt=Slash>
  <area id=first shape=rect coords=200,180,280,260 href=#4 alt=First><area id=behind shape=rect coords=190,170,290,270 href=#5 alt=Behind>
  <area id=low shape=rect coords=100,1900,9999,9999 href=#6 alt=Low>
  <area id=rest shape=default href=#7 alt=Rest></map>
<map name=unused><area id=nowhere coords=0,0,50,50 href=#8 alt=Nowhere></map>
<div style='height:300px;width:500px;overflow:auto;position:relative'><img id=plan usemap=#plan width=400 height=2000 alt=Plan
  src='data:image/svg+xml,<svg xmlns=\"http://www.w3.org/2000/svg\"/>'></div>
<div id=cover hidden style='position:fixed;inset:0'></div><p id=log></p><p id=over></p><div style='height:3000px'></div>
<script>addEventListener('click', e => { e.preventDefault(); log.textContent = e.target.id; });
addEventListener('mouseover', e => { over.textContent = e.target.id; });</script>";

// Regression: an <area> has no box of its own, so it was never ready.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_area_of_an_image_map_takes_clicks_and_hovers() {
    let server = HttpFixture::html(IMAGE_MAP).await;
    for mode in [
        eoka::Mode::Plain,
        eoka::Mode::Stealth(eoka::Stealth::default()),
    ] {
        let browser = crate::support::pinned(|config| config.mode = mode)
            .await
            .unwrap();
        let page = browser.new_page(&server.url).await.unwrap();
        for id in ["square", "round", "slash", "low", "behind", "first", "rest"] {
            page.locator(format!("#{id}").as_str())
                .click()
                .expect(Expectation::text("#log", id))
                .await
                .unwrap_or_else(|error| panic!("{id}: {error}"));
        }
        page.locator("role:link:Round")
            .hover()
            .expect(Expectation::text("#over", "round"))
            .await
            .unwrap();
        assert!(!page.locator("role:link:Nowhere").exists().await.unwrap());

        page.eval("cover.hidden = false").discard().await.unwrap();
        for (id, why) in [("round", "covered by div#cover"), ("nowhere", "hidden")] {
            let error = page
                .locator(format!("#{id}").as_str())
                .click()
                .timeout(Duration::from_millis(1500))
                .await
                .unwrap_err();
            let receipt = error.receipt().unwrap();
            assert_eq!(receipt.dispatch, eoka::DispatchState::NotSent, "{id}");
            assert!(error.to_string().contains(why), "{id}: {error}");
        }
        browser.close().await.unwrap();
    }
}

/// A card, a table row and an image map, full of small things that do something
/// else, none of them in the middle.
const WITH_CONTROLS_INSIDE: &str = "<!doctype html><style>body{margin:0;font:14px sans-serif}
#card{position:relative;width:260px;height:180px;background:#eee}#card>*{position:absolute;width:30px;height:14px;padding:0;border:0;background:#ccd}
#card div{cursor:pointer}td{height:36px;background:#def}</style>
<div id=card></div><table><tr id=row></tr></table><map name=plan></map>
<img usemap=#plan width=200 height=160 style='display:block;margin:.4px' src='data:image/svg+xml,<svg xmlns=\"http://www.w3.org/2000/svg\"/>'>
<p id=count>0</p><p id=wrong></p><script>
for (let i = 0; i < 42; i++) if (i % 7 !== 3) card.insertAdjacentHTML('beforeend',
  `<${i % 2 ? 'div' : 'button'} class=other style='left:${5 + i % 7 * 37}px;top:${8 + Math.floor(i / 7) * 30}px'></${i % 2 ? 'div' : 'button'}>`);
for (let i = 0; i < 9; i++) row.insertAdjacentHTML('beforeend', i === 4 ? '<td>Active since May</td>'
  : '<td>Ann <input type=checkbox class=other> <a href=#x class=other>Remove</a> <span tabindex=0 class=other>star</span></td>');
for (let y = 3; y < 160; y += 9) if (y < 70 || y > 90) document.querySelector('map').insertAdjacentHTML('beforeend',
  `<area class=other coords=0,${y},200,${y + 5} href=#>`);
document.querySelector('map').insertAdjacentHTML('beforeend', '<area id=rest shape=default href=#>');
addEventListener('click', e => { e.preventDefault(); count.textContent++;
  if (e.target.closest('.other')) wrong.append(`${e.target.localName} at ${e.clientX},${e.clientY} `); });</script>";

// Regression: a click at a person's pace lands beside the middle, where it
// pressed a button inside the card, or the area next to the one it was for.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_human_click_beside_the_middle_presses_nothing_else_in_the_target() {
    const CLICKS: usize = 12;
    let server = HttpFixture::html(WITH_CONTROLS_INSIDE).await;
    let browser = crate::support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    for (done, id) in ["#card", "#row", "#rest"].into_iter().enumerate() {
        for _ in 0..CLICKS {
            page.locator(id).click().human().await.unwrap();
        }
        let count = ((done + 1) * CLICKS).to_string();
        page.wait_until(Expectation::text("#count", count))
            .await
            .unwrap();
        let wrong = page.eval::<String>("wrong.textContent").await.unwrap();
        assert_eq!(wrong, "", "{id}");
    }
    browser.close().await.unwrap();
}

/// Links of two lines with less than a pixel between them, only those whose
/// middle is on the link while the whole pixel next to it is not.
const NARROW_GAPS: &str = "<!doctype html><style>body{margin:0}p{position:absolute;left:20px;width:190px;margin:0}</style>
<p id=missed style='top:0'></p><script>
let top_ = 30;
for (const size of [13, 14, 15, 16, 17, 18]) for (const line of [1.2, 1.25, 1.3, 1.4]) for (let part = 0; part < 1; part += 0.125) {
  const p = document.createElement('p');
  p.style.cssText = `font:${size}px/${line} sans-serif;top:${top_ + part}px`;
  p.innerHTML = '<a href=#x>Orders of the winter season and spring</a> and more';
  document.body.append(p);
  const { x, y, width, height } = p.firstChild.getBoundingClientRect(), at = [x + width / 2, y + height / 2];
  const on = (x, y) => document.elementFromPoint(x, y) === p.firstChild;
  if (top_ < 500 && on(...at) && !on(...at.map(Math.round))) top_ += 60; else p.remove();
}
addEventListener('mousedown', e => { if (e.target.localName !== 'a') missed.append(`${e.clientX},${e.clientY} `); });</script>";

// Regression: the press went between the lines, and the click was a success.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_click_on_a_link_of_two_lines_does_not_go_between_them() {
    let server = HttpFixture::html(NARROW_GAPS).await;
    let browser = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let page = browser.new_page(&server.url).await.unwrap();
    let links = page.locator("a").all().await.unwrap();
    assert!(!links.is_empty());
    for link in links {
        link.click().await.unwrap();
    }
    let missed = page.eval::<String>("missed.textContent").await.unwrap();
    assert_eq!(missed, "");
    browser.close().await.unwrap();
}

/// Links without a box of their own, and two boxes that show nothing.
const WITHOUT_BOX: &str = "<!doctype html><style>.card{position:relative;width:240px;height:60px;background:#def}</style>
<div style='height:2000px'></div>
<a id=contents href=#1 style='display:contents'><span hidden>New</span><span style='display:block;width:200px;height:30px'>First report</span></a>
<div class=card><a id=layer href=#2 aria-label='Second report'><span style='position:absolute;inset:0'></span></a><button style='position:absolute;right:0'>Save</button></div>
<a id=floats href=#3><b style='float:left;width:60px;height:40px'>Third</b><b style='float:right;width:60px;height:40px'>report</b></a>
<x-go id=host style='display:contents'></x-go>
<a id=gone href=#5 style='display:contents'><span hidden>Fifth report</span></a>
<div id=closed style='height:0;overflow:hidden'><p>Sixth report</p></div><p id=log></p>
<script>host.attachShadow({ mode: 'open' }).innerHTML = '<button>Fourth report</button>';
addEventListener('click', e => { log.textContent = e.target.closest('[id]').id; });</script>";

// Regression: these counted as hidden, so nothing pressed them.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_link_that_only_its_content_shows_is_pressed_there() {
    let server = HttpFixture::html(WITHOUT_BOX).await;
    let browser = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let page = browser.new_page(&server.url).await.unwrap();
    for (target, id) in [
        ("#contents", "contents"),
        ("role:link:Second report", "layer"),
        ("role:link:First report", "contents"),
        ("#floats", "floats"),
        ("text:First report", "contents"),
        ("#host", "host"),
    ] {
        page.locator(target)
            .click()
            .expect(Expectation::text("#log", id))
            .await
            .unwrap_or_else(|error| panic!("{target}: {error}"));
        page.locator(target).hover().await.unwrap();
    }
    for (id, visible) in [("contents", true), ("gone", false), ("closed", false)] {
        let state = page.locator(format!("#{id}").as_str()).state().await;
        assert_eq!(state.unwrap().unwrap().visible, visible, "{id}");
    }
    browser.close().await.unwrap();
}

/// A slice of a ring, a pin half behind another, a row wider than its list, a
/// card half under a panel with a button beside its middle, and a button whose
/// middle is covered for a moment.
const PARTS: &str = "<!doctype html><style>body{margin:0}.pin{position:absolute;width:30px;height:40px;background:red}</style>
<svg width=200 height=200 style='display:block'><rect width=200 height=200 fill=#eee /><path id=slice d='M100 10A90 90 0 1 1 10 100L40 100A60 60 0 1 0 100 40Z' fill=#48c /></svg>
<div style='position:relative;height:60px'><i id=pin class=pin style='left:20px'></i><i class=pin style='left:32px'></i></div>
<div style='width:220px;overflow:auto'><div id=row style='width:2500px;height:30px;background:#def'>src/action/perform.rs</div></div>
<div style='position:relative;width:300px;height:90px'><div id=card style='height:90px;background:#dfd'><button style='position:absolute;left:120px;top:20px;width:20px;height:50px'></button></div>
<div style='position:absolute;left:140px;top:0;width:160px;height:90px;background:#999'></div></div>
<div style='position:relative;width:200px;height:40px'><button id=late style='width:200px;height:40px'>Send</button><div id=toast style='position:absolute;left:80px;top:0;width:120px;height:40px;background:#fd8'></div></div>
<p id=log></p><script>addEventListener('click', e => { log.textContent = `${e.target.id} ${e.clientX}`; });</script>";

// Regression: only the middle and the lines of a target were tried, so these
// counted as covered until the deadline.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_target_whose_middle_is_covered_is_pressed_beside_it() {
    let server = HttpFixture::html(PARTS).await;
    for mode in [eoka::Mode::Plain, eoka::Mode::default()] {
        let native = matches!(mode, eoka::Mode::Plain);
        let browser = support::launch(|c| c.mode = mode).await;
        let page = browser.new_page(&server.url).await.unwrap();
        for id in ["slice", "pin", "row", "card"] {
            page.locator(format!("#{id}").as_str())
                .click()
                .expect(Expectation::text_contains("#log", id))
                .await
                .unwrap_or_else(|error| panic!("{id}: {error}"));
        }
        // What leaves soon is waited for.
        page.eval("setTimeout(() => toast.remove(), 150)")
            .discard()
            .await
            .unwrap();
        page.locator("#late")
            .click()
            .expect(Expectation::text_contains("#log", "late"))
            .await
            .unwrap();
        if native {
            let log = page.eval::<String>("log.textContent").await.unwrap();
            assert_eq!(log, "late 100");
        }
        browser.close().await.unwrap();
    }
}

// Regression: a drag pressed where the target had been before the pointer
// came, and dragged what lay there instead.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_drag_starts_on_a_target_that_moves_under_the_pointer() {
    let server = HttpFixture::html(
        "<!doctype html><style>#t{width:60px;height:40px;background:#8cf}</style><div id=t></div><p id=log></p>
<script>t.onmouseover = () => { t.style.translate = '80px 0'; };
onmousedown = e => { log.textContent = `${e.target.id} `; }; onmouseup = e => { log.append(e.clientX); };</script>",
    )
    .await;
    let browser = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.locator("#t")
        .drag(30.0, 0.0)
        .expect(Expectation::text("#log", "t 148"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

// Regression: a click at a person's pace pressed a button that the card shows
// only once the pointer is on it.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_human_click_presses_no_button_that_its_hover_shows() {
    let server = HttpFixture::html(
        "<!doctype html><style>#card{position:relative;width:260px;height:180px;background:#eee}
#card button{display:none;position:absolute;width:30px;height:18px;padding:0}#card:hover button{display:block}</style>
<div id=card></div><p id=away>Away</p><p id=count>0</p><p id=wrong></p><script>
for (let i = 0; i < 42; i++) if (i !== 17 && i !== 24) card.insertAdjacentHTML('beforeend',
  `<button style='left:${5 + i % 7 * 37}px;top:${8 + Math.floor(i / 7) * 30}px'></button>`);
card.onclick = e => { count.textContent++; if (e.target !== card) wrong.append(`${e.clientX},${e.clientY} `); };</script>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    for clicks in 1..=12 {
        page.locator("#card")
            .click()
            .human()
            .expect(Expectation::text("#count", clicks.to_string()))
            .await
            .unwrap();
        let wrong = page.eval::<String>("wrong.textContent").await.unwrap();
        assert_eq!(wrong, "", "after {clicks}");
        page.mouse().move_to(150.0, 400.0).await.unwrap();
    }
    browser.close().await.unwrap();
}

// Regression: a script asked the link, once the page had taken it out, for the
// host of its shadow root and got that of its address.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_human_click_waits_for_a_link_that_the_page_keeps_replacing() {
    let server = HttpFixture::html(
        "<!doctype html><p id=log>0</p><p><a href='#x'>Next page</a></p><script>
onclick = () => log.textContent++;
const { port1, port2 } = new MessageChannel();
let until = 0, frame = 0;
port1.onmessage = () => { const link = document.querySelector('a'); link.replaceWith(link.cloneNode(true)); };
const draw = () => { if (performance.now() < until && frame++ % 2) port2.postMessage(0); requestAnimationFrame(draw); };
draw();</script>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    for clicks in 1..=6 {
        page.eval("until = performance.now() + 700")
            .discard()
            .await
            .unwrap();
        page.locator("a")
            .click()
            .human()
            .expect(Expectation::text("#log", clicks.to_string()))
            .await
            .unwrap();
    }
    browser.close().await.unwrap();
}

// Regression: Chrome lays out nothing in such an iframe until it is scrolled to,
// so its button counted as hidden and nothing scrolled there.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_target_in_an_iframe_that_chrome_skips_is_scrolled_to() {
    let server = HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        Response::html(&match request.target.as_str() {
            "/inner" => "<button onclick='textContent=`Paid`'>Pay</button>".to_owned(),
            host => format!("<!doctype html><div style='height:9000px'></div>
<div style='content-visibility:auto;contain-intrinsic-size:auto 300px'><iframe src=http:/{host}:{port}/inner></iframe></div>"),
        })
    })
    .await;
    let browser = support::site_isolated_browser().await;
    let page = browser.new_blank_page().await.unwrap();
    for host in ["/127.0.0.1", "/other.test"] {
        let url = format!("{}{host}", server.url.trim_end_matches('/'));
        page.goto(url).await.unwrap();
        page.locator("button")
            .click()
            .expect(Expectation::visible("text:Paid"))
            .await
            .unwrap();
    }
    browser.close().await.unwrap();
}

// Regression: a hover at machine speed failed on a row that the page draws anew
// once the pointer is on it.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_hover_goes_on_with_what_the_page_puts_in_place_of_its_target() {
    let server = HttpFixture::html(
        "<!doctype html><div id=row>Ann</div><script>row.onmouseover = () => {
  const drawn = row.cloneNode(true); drawn.dataset.drawn = 1; row.replaceWith(drawn); };</script>",
    )
    .await;
    let browser = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let page = browser.new_page(&server.url).await.unwrap();
    let receipt = page.locator("#row").hover().await.unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    assert!(page.locator("#row[data-drawn]").exists().await.unwrap());
    browser.close().await.unwrap();
}

// Regression: once the page had taken out the target of a scroll at a person's
// pace, a script failed on it.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_human_click_scrolls_to_a_row_that_the_page_draws_anew_meanwhile() {
    let server = HttpFixture::html(
        "<!doctype html><p id=log></p><div style='height:6000px'></div><div id=row>Ann</div><div style='height:900px'></div>
<script>row.onclick = () => { log.textContent = 'clicked'; };
let left = 0; onwheel = () => { left ||= 30; };
setInterval(() => { if (left > 1) { left--; const drawn = row.cloneNode(true); drawn.onclick = row.onclick; row.replaceWith(drawn); } }, 40);</script>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.locator("#row")
        .click()
        .human()
        .expect(Expectation::text("#log", "clicked"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}
