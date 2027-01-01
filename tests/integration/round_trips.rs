//! How often a step waits for a distant Chrome.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use eoka::{Action, Browser, Expectation, InputMode, LocatorSpec, Page};

use crate::compression::tunnel;
use crate::support::{self, HttpFixture, Response};

/// A page of a Chrome 80 ms away.
struct Distant {
    owner: Browser,
    browser: Browser,
    trips: Arc<AtomicUsize>,
}

impl Distant {
    async fn start(mode: eoka::Mode) -> Self {
        let owner = support::launch(|config| {
            config.mode = eoka::Mode::Plain;
            config.launch.extra_args.push("--site-per-process".into());
        })
        .await;
        let address = owner.endpoint().unwrap().split('/').nth(2).unwrap();
        let link = tunnel(address.to_owned()).await;
        let connecting = Browser::connect(link.port);
        let browser = match mode {
            eoka::Mode::Stealth(stealth) => {
                connecting.stealth(stealth, eoka::Viewport::default()).await
            }
            _ => connecting.await,
        };
        Self {
            owner,
            browser: browser.unwrap(),
            trips: link.trips,
        }
    }

    /// The fewest round trips that `step` takes in three runs: what an earlier
    /// step leaves to be cleaned up, or an event of the page, may add one.
    async fn trips<T>(&self, step: impl AsyncFn() -> eoka::Result<T>) -> usize {
        let mut fewest = usize::MAX;
        for _ in 0..3 {
            // Lets what is under way arrive, so that it counts for no step.
            self.browser.tabs().await.unwrap();
            self.trips.store(0, Ordering::Relaxed);
            step().await.unwrap();
            fewest = fewest.min(self.trips.load(Ordering::Relaxed));
        }
        fewest
    }

    async fn close(self) {
        self.browser.disconnect().await.unwrap();
        self.owner.close().await.unwrap();
    }
}

async fn open(distant: &Distant, fixture: &HttpFixture) -> Page {
    distant.browser.new_page(&fixture.url).await.unwrap()
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_navigation_does_not_ask_the_old_document() {
    let fixture = HttpFixture::html("<p>Text</p>").await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let page = open(&distant, &fixture).await;
    let trips = distant.trips(async || page.goto(&fixture.url).await).await;
    assert!(trips <= 5, "{trips} round trips");
    distant.close().await;
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_look_finds_and_reads_in_one_round_trip() {
    let fixture = HttpFixture::html("<p id=there>Text</p><input value=x>").await;
    for mode in [
        eoka::Mode::Plain,
        eoka::Mode::Stealth(eoka::Stealth::default()),
    ] {
        let distant = Distant::start(mode).await;
        let page = open(&distant, &fixture).await;
        let there = page.locator("#there");
        let visible = Expectation::visible("#there");
        let element = there.element().await.unwrap();
        let steps = [
            (
                "exists",
                distant.trips(async || there.exists().await).await,
                1,
            ),
            (
                "state",
                distant.trips(async || there.state().await).await,
                1,
            ),
            (
                "wait",
                distant
                    .trips(async || page.wait_until(visible.clone()).await)
                    .await,
                1,
            ),
            (
                "text",
                distant.trips(async || element.text().await).await,
                2,
            ),
        ];
        for (step, trips, most) in steps {
            assert!(trips <= most, "{step}: {trips} round trips");
        }
        distant.close().await;
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_action_asks_once_for_what_it_knows() {
    let fixture = HttpFixture::html(
        "<button onclick='done.textContent = ++clicks'>Go</button><p id=done></p>
         <select><option value=a>A<option value=b>B<option value=c>C</select>
         <script>let clicks = 0</script>",
    )
    .await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let page = open(&distant, &fixture).await;
    let button = page.locator("button");
    let trips = distant.trips(async || button.click().await).await;
    assert!(trips <= 10, "click: {trips} round trips");
    let trips = distant.trips(async || button.hover().await).await;
    assert!(trips <= 8, "hover: {trips} round trips");
    assert_eq!(page.eval::<u32>("clicks").await.unwrap(), 3);
    let values = AtomicUsize::new(0);
    let trips = distant
        .trips(async || {
            let next = ["c", "a", "c"][values.fetch_add(1, Ordering::Relaxed)];
            page.locator("select").select([next]).await
        })
        .await;
    assert!(trips <= 11, "select: {trips} round trips");
    distant.close().await;
}

struct Accept;

impl eoka::DispatchObserver for Accept {
    fn before_dispatch(&self, _: eoka::DispatchPhase) -> eoka::ObserverFuture<'_> {
        Box::pin(async {
            // Long enough that a key sent out of turn would pass this one.
            tokio::time::sleep(std::time::Duration::from_millis(3)).await;
            Ok(())
        })
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_observed_select_does_not_wait_for_each_key() {
    let fixture = HttpFixture::html(
        "<select id=s></select>
         <script>for (let n = 0; n < 50; n++) s.add(new Option('Country ' + n))</script>",
    )
    .await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let page = open(&distant, &fixture).await;
    let turn = AtomicUsize::new(0);
    let select = async || {
        let next = ["Country 30", "Country 12", "Country 41"][turn.fetch_add(1, Ordering::Relaxed)];
        let options = eoka::ActionOptions::default().with_observer(Arc::new(Accept));
        page.act(Action::select("select", [next]))
            .options(options)
            .await?;
        let chosen: String = page.eval("document.querySelector('select').value").await?;
        assert_eq!(chosen, next);
        Ok(())
    };
    let trips = distant.trips(select).await;
    assert!(trips <= 22, "{trips} round trips");
    distant.close().await;
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_few_matches_are_listed_in_three_round_trips() {
    let fixture = HttpFixture::html("<label>Name <input></label><p>1<p>2<p>3").await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let page = open(&distant, &fixture).await;
    let list = page.locator("p");
    let trips = distant.trips(async || list.all().await).await;
    assert_eq!(list.all().await.unwrap().len(), 3);
    assert!(trips <= 3, "{trips} round trips");
    distant.close().await;
}

/// Counts its clicks in the DOM: a frame is read from an isolated world.
const FRAMED_BUTTON: &str = "<body data-clicks=0>
    <button onclick='document.body.dataset.clicks++'>Go</button>";

async fn framed_clicks(page: &Page, frame: &eoka::FrameId) -> u32 {
    page.eval("Number(document.body.dataset.clicks)")
        .frame(eoka::Frame::Id(frame.clone()))
        .await
        .unwrap()
}

/// A page with a button in an iframe of its own site and in one of another.
async fn framed() -> HttpFixture {
    HttpFixture::start(|request| async move {
        if request.target.starts_with("/frame") {
            return Response::html(FRAMED_BUTTON);
        }
        Response::html(
            "<iframe id=near src=/frame></iframe><iframe id=far></iframe>
             <script>document.getElementById('far').src =
                location.href.replace('127.0.0.1', 'localhost') + 'frame'</script>",
        )
    })
    .await
}

/// The iframe of `page` on `host`, once its button shows.
async fn frame_on(page: &Page, host: &str) -> eoka::FrameId {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let frames = page.frames().await.unwrap();
        let on_host = |url: &str| url.contains(host) && url.ends_with("/frame");
        if let Some(frame) = frames.iter().find(|frame| on_host(&frame.info.url)) {
            let id = frame.info.id.clone();
            let button = LocatorSpec::css("button").in_frame(id.clone());
            page.wait_until(Expectation::visible(button)).await.unwrap();
            return id;
        }
        assert!(tokio::time::Instant::now() < deadline, "no frame on {host}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_click_in_an_iframe_finds_the_way_there_once() {
    let fixture = framed().await;
    for (mode, hosts) in [
        (
            eoka::Mode::Plain,
            &[("127.0.0.1", 16), ("localhost", 20)][..],
        ),
        (eoka::Mode::default(), &[("localhost", 20)]),
    ] {
        let distant = Distant::start(mode).await;
        for &(host, most) in hosts {
            let page = open(&distant, &fixture).await;
            let frame = frame_on(&page, host).await;
            let button = page.locator("button").in_frame(frame.clone());
            let trips = distant.trips(async || button.click().await).await;
            assert!(trips <= most, "{host}: {trips} round trips");
            let clicks = framed_clicks(&page, &frame).await;
            assert_eq!(clicks, 3, "{host}");
        }
        distant.close().await;
    }
}

/// What the pointer finds on its way moves the target and leaves a trap there.
const DODGES: &str = "const dodge = (moving, trap) => addEventListener('mousemove', () => {
        if (moving.dataset.moved) return;
        moving.dataset.moved = true;
        const place = moving.getBoundingClientRect();
        trap.style.cssText = `position:fixed;left:${place.left}px;top:${place.top}px;
            width:${place.width}px;height:${place.height}px`;
        moving.style.cssText += ';position:fixed;left:400px;top:300px';
    }, true);";

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_target_that_moves_under_the_pointer_is_not_pressed_where_it_was() {
    let fixture = HttpFixture::start(|request| async move {
        let html = match request.target.as_str() {
            "/frame" => FRAMED_BUTTON.into(),
            // The iframe itself moves away: its own page notices nothing.
            "/moving-frame" => format!(
                "<iframe id=moving src=/frame></iframe>
                 <button id=trap onclick='trapped = true'>Trap</button>
                 <script>trapped = false; {DODGES}
                 moving.onload = () => moving.contentWindow.addEventListener('mousemove',
                    () => dispatchEvent(new Event('mousemove')), true);
                 dodge(moving, trap)</script>"
            ),
            _ => format!(
                "<button id=moving onclick='clicks++'>Go</button>
                 <button id=trap onclick='trapped = true'>Trap</button>
                 <script>clicks = 0; trapped = false; {DODGES} dodge(moving, trap)</script>"
            ),
        };
        Response::html(&html)
    })
    .await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let page = open(&distant, &fixture).await;
    page.locator("#moving").click().await.unwrap();
    let seen: (u32, bool) = page.eval("[clicks, trapped]").await.unwrap();
    assert_eq!(seen, (1, false));

    page.goto(format!("{}moving-frame", fixture.url))
        .await
        .unwrap();
    let frame = frame_on(&page, "127.0.0.1").await;
    let button = page.locator("button").in_frame(frame.clone());
    button.click().await.unwrap();
    assert!(!page.eval::<bool>("trapped").await.unwrap());
    let clicks = framed_clicks(&page, &frame).await;
    assert_eq!(clicks, 1);
    distant.close().await;
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn looks_at_once_do_not_read_each_others_elements() {
    let fixture = HttpFixture::html(
        "<button id=on>On</button><button id=off disabled>Off</button><p id=gone hidden>Gone</p>",
    )
    .await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let page = open(&distant, &fixture).await;
    let looks = (0..60).map(|n| {
        let (target, expected) = [
            ("#on", Some((true, true))),
            ("#off", Some((true, false))),
            ("#gone", Some((false, true))),
            ("#none", None),
        ][n % 4];
        let locator = page.locator(target);
        async move {
            let state = locator.state().await.unwrap();
            let state = state.map(|state| (state.visible, state.enabled));
            assert_eq!(state, expected, "{target}");
        }
    });
    futures_util::future::join_all(looks).await;
    distant.close().await;
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_typed_character_takes_two_round_trips() {
    let fixture = HttpFixture::html("<input>").await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let page = open(&distant, &fixture).await;
    let input = page.locator("input");
    // Each another text: a field that holds it already is left alone.
    let fills = async |texts: [&'static str; 3]| {
        let turn = AtomicUsize::new(0);
        let fill = async || {
            input
                .fill(texts[turn.fetch_add(1, Ordering::Relaxed)])
                .await
        };
        distant.trips(fill).await
    };
    let one = fills(["a", "b", "c"]).await;
    let nine = fills(["Ab, Cd: e", "Fg, Hi: j", "Kl, Mn: o"]).await;
    assert!(nine <= one + 8 * 2, "{one} and {nine} round trips");
    distant.close().await;
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_fill_over_other_text_looks_at_the_field_no_more_often() {
    let fixture = HttpFixture::html("<input id=empty><input id=held>").await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let page = open(&distant, &fixture).await;
    let fills = async |field: &str, before: &str| {
        let set = format!("document.querySelector('{field}').value='{before}'");
        let mut fewest = usize::MAX;
        for _ in 0..3 {
            page.eval(&set).discard().await.unwrap();
            distant.browser.tabs().await.unwrap();
            distant.trips.store(0, Ordering::Relaxed);
            page.locator(field).fill("5").await.unwrap();
            fewest = fewest.min(distant.trips.load(Ordering::Relaxed));
        }
        fewest
    };
    let (empty, held) = (fills("#empty", "").await, fills("#held", "1").await);
    assert_eq!(held, empty, "over other text and into an empty field");
    distant.close().await;
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_target_that_slides_slowly_is_pressed_from_afar() {
    let fixture = HttpFixture::html(
        "<style>@keyframes slide { to { translate: 300px 0 } }
             button { width: 120px; height: 40px; animation: slide 30s linear }</style>
         <button onclick='clicks++' onmousedown='pressed++'>Go</button>
         <script>let clicks = 0, pressed = 0; onmousedown = () => downs++; let downs = 0</script>",
    )
    .await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let page = open(&distant, &fixture).await;
    let quick = std::time::Duration::from_secs(10);
    let button = page.locator("button");
    button.click().timeout(quick).await.unwrap();
    button.click().human().timeout(quick).await.unwrap();
    button.drag(5.0, 0.0).timeout(quick).await.unwrap();
    let seen: (u32, u32, u32) = page.eval("[clicks, pressed, downs]").await.unwrap();
    assert_eq!((seen.0 >= 2, seen.1, seen.2), (true, 3, 3), "{seen:?}");
    distant.close().await;
}

/// A link that delivers nothing for a while looks like a page that asks for nothing.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_stalled_link_is_no_idle_network() {
    let fixture = HttpFixture::start(|request| async move {
        Response::html(match request.target.as_str() {
            "/" => "<script>setInterval(() => fetch('/poll'), 100)</script>",
            _ => "",
        })
    })
    .await;
    let owner = support::launch(|config| config.mode = eoka::Mode::Plain).await;
    let address = owner.endpoint().unwrap().split('/').nth(2).unwrap();
    let link = tunnel(address.to_owned()).await;
    let browser = Browser::connect(link.port).await.unwrap();
    let page = browser.new_page(&fixture.url).await.unwrap();
    let ms = std::time::Duration::from_millis;
    let stall = async {
        tokio::time::sleep(ms(300)).await;
        link.one_way.store(1000, Ordering::Relaxed);
    };
    let idle = async {
        let idle = Expectation::network_idle(ms(500));
        page.wait_until(idle).timeout(ms(6000)).await
    };
    let (idle, ()) = tokio::join!(idle, stall);
    assert!(idle.is_err(), "the page asks ten times a second");
    browser.disconnect().await.unwrap();
    owner.close().await.unwrap();
}

const TYPED: &str = "The fox, 1 of 2!";

fn fill(value: &str, input_mode: InputMode) -> Action {
    Action::Fill {
        target: LocatorSpec::css("#field"),
        value: value.to_owned(),
        input_mode: Some(input_mode),
    }
}

/// Every key event of the field and what it held then.
const KEY_LOG: &str = "<textarea id=field></textarea><script>keys = [];
    for (const type of ['keydown', 'keypress', 'input', 'keyup']) field.addEventListener(type,
        event => keys.push([type, event.key ?? event.data, event.shiftKey ?? null, field.value]))</script>";

// Regression: a character took two or three round trips, one after another.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_character_takes_one_round_trip_and_the_page_sees_the_same_keys() {
    type Keys = Vec<(String, String, Option<bool>, String)>;
    let fixture = HttpFixture::html(KEY_LOG).await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let near = distant.owner.new_page(&fixture.url).await.unwrap();
    let page = open(&distant, &fixture).await;
    let sequential = fill(TYPED, InputMode::Sequential);
    let trips = distant
        .trips(async || {
            page.goto(&fixture.url).await?;
            page.act(sequential.clone()).await
        })
        .await;
    let characters = TYPED.chars().count();
    assert!(trips < characters * 3 / 2 + 6, "{trips} round trips");
    for mode in [InputMode::Sequential, InputMode::Human] {
        let mut seen: Vec<Keys> = Vec::new();
        for page in [&near, &page] {
            page.goto(&fixture.url).await.unwrap();
            page.act(fill(TYPED, mode)).await.unwrap();
            seen.push(page.eval("keys").await.unwrap());
        }
        assert_eq!(seen[0], seen[1]);
    }
    distant.close().await;
}

// The look for the next character goes out with the keys of this one, and must
// not be answered from before them.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_distant_fill_stops_at_once_when_the_page_moves_the_focus() {
    let fixture = HttpFixture::start(|request| async move {
        let event = request.target.trim_start_matches('/');
        Response::html(&format!(
            "<input id=field><input id=other><script>
             field.addEventListener('{event}', () => {{
                 for (const end = performance.now() + 30; performance.now() < end;);
                 if (field.value.length === 6) other.focus();
             }})</script>"
        ))
    })
    .await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let page = open(&distant, &fixture).await;
    for event in ["input", "keyup"] {
        for mode in [InputMode::Sequential, InputMode::Human] {
            let url = format!("{}{event}", fixture.url);
            page.goto(url).await.unwrap();
            let error = page.act(fill("abcdefghij", mode)).await.unwrap_err();
            assert_eq!(error.code(), eoka::ErrorCode::ActionabilityChanged);
            let held: (String, String) = page.eval("[field.value, other.value]").await.unwrap();
            assert_eq!(held, ("abcdef".into(), String::new()), "{event} {mode:?}");
        }
    }
    distant.close().await;
}

// The look for the next character goes out with the keys of this one. If it came
// first, it lifted the watch over them, and a space pressed the focused button.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_look_that_overtakes_a_key_leaves_it_watched() {
    let fixture = HttpFixture::html(
        "<input id=field><button onclick='clicks++'>Go</button><script>let clicks = 0</script>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let script = concat!(
        include_str!("../../src/action/focus.js"),
        include_str!("../../src/action/stray_key.js"),
        "globalThis.watchKey = watchKey"
    );
    let watch = format!("(() => {{{script}}})()");
    page.eval(&watch).discard().await.unwrap();
    // The later look saw the focus go, or came just before it went.
    for later in [
        "go(); watchKey(field, null, true)",
        "watchKey(field, 'd', true); go()",
    ] {
        let looks = format!(
            "field.focus(); watchKey(field, ' ');
             {{ const go = () => document.querySelector('button').focus(); {later} }}"
        );
        page.eval(&looks).discard().await.unwrap();
        page.keyboard().press("Space").await.unwrap();
        assert_eq!(page.eval::<u32>("clicks").await.unwrap(), 0, "{later}");
        // The watch was over that one press only.
        page.keyboard().press("Space").await.unwrap();
        let clicks = page.eval::<u32>("[clicks, clicks = 0][0]");
        assert_eq!(clicks.await.unwrap(), 1, "{later}");
    }
    // A field that types the text itself gets no keypress; its key has come too.
    let masked = "field.onkeydown = event => event.preventDefault();
                  field.focus(); watchKey(field, ' ')";
    page.eval(masked).discard().await.unwrap();
    page.keyboard().press("Space").await.unwrap();
    let next = "watchKey(field, ' ', true); document.querySelector('button').focus()";
    page.eval(next).discard().await.unwrap();
    page.keyboard().press("Space").await.unwrap();
    assert_eq!(page.eval::<u32>("clicks").await.unwrap(), 0);
    browser.close().await.unwrap();
}

// Regression: the key that was on its way when a timer of the page moved the
// focus went into the other field, or pressed the button there.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_key_under_way_does_not_follow_the_focus_elsewhere() {
    let fixture = HttpFixture::html(
        "<input id=field><input id=other><button>Go</button><script>
         let clicks = 0, next = 'input + input';
         document.querySelector('button').onclick = () => clicks++;
         let after = 3, kept;
         field.oninput = () => field.value.length === after && setTimeout(() => {
             kept = field.value;
             document.querySelector(next).focus();
         }, 20)</script>",
    )
    .await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let page = open(&distant, &fixture).await;
    for (next, after) in [("input + input", "abc"), ("button", "abc"), ("button", "a")] {
        for mode in [InputMode::Sequential, InputMode::Human] {
            page.goto(&fixture.url).await.unwrap();
            let set = format!("next = '{next}'; after = {}", after.len());
            page.eval(&set).discard().await.unwrap();
            let error = page
                .act(fill(&format!("{after}  de"), mode))
                .await
                .unwrap_err();
            assert_eq!(error.code(), eoka::ErrorCode::ActionabilityChanged);
            // A slow machine may run the timer after one more key.
            let (kept, held): (String, (String, String, u32)) = page
                .eval("[kept, [field.value, other.value, clicks]]")
                .await
                .unwrap();
            assert!(kept.starts_with(after), "{kept:?}");
            assert_eq!(held, (kept, String::new(), 0), "{next} {mode:?}");
            // The field takes the same key again, and so do others.
            page.locator("#field").fill(" ").await.unwrap();
            page.locator("#other").fill(" x").await.unwrap();
            let held: (String, String) = page.eval("[field.value, other.value]").await.unwrap();
            assert_eq!(held, (" ".into(), " x".into()));
        }
    }
    // The focus moves between the press of the third key and its text.
    let script = "field.oninput = null; onkeydown = event => { if (event.key === 'c') queueMicrotask(() => document.querySelector('input + input').focus()) }";
    page.goto(&fixture.url).await.unwrap();
    page.eval(script).discard().await.unwrap();
    let error = page
        .act(fill("abcd", InputMode::Sequential))
        .await
        .unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::ActionabilityChanged);
    let held: (String, String) = page.eval("[field.value, other.value]").await.unwrap();
    assert_eq!(held, ("ab".into(), String::new()));
    distant.close().await;
}

// Regression: the watch over the next key of a text outlived text that went in
// without keys and typing that was given up. For 3 s it took the first press of
// that key meant for another element.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_press_after_an_insertion_or_an_abandoned_fill_arrives() {
    let fixture = HttpFixture::html("<input id=field><input id=other>").await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let page = open(&distant, &fixture).await;
    let pressed = async || {
        let focus =
            "const other = document.querySelector('#other'); other.value = ''; other.focus()";
        page.eval(&format!("{{ {focus} }}"))
            .discard()
            .await
            .unwrap();
        page.keyboard().press("x").await.unwrap();
        page.eval::<String>("other.value").await.unwrap()
    };
    page.act(fill("xyz", InputMode::Bulk)).await.unwrap();
    assert_eq!(pressed().await, "x");
    for given_up in (300..1000).step_by(23) {
        let wait = std::time::Duration::from_millis(given_up);
        let typing = page.act(fill(
            "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
            InputMode::Sequential,
        ));
        let _ = tokio::time::timeout(wait, typing).await;
        assert_eq!(pressed().await, "x", "given up after {given_up} ms");
    }
    distant.close().await;
}

/// A page adds entries whenever it likes, also between two commands.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_new_page_keeps_the_history_it_adds_after_loading() {
    let fixture = HttpFixture::start(|request| async move {
        let after = request.target.rsplit('/').next().unwrap_or("0");
        Response::html(&format!(
            "<script>onload = () => setTimeout(() => history.pushState(0, '', '/added'), {after})</script>"
        ))
    })
    .await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let mut lost = Vec::new();
    for after in (0..640).step_by(40) {
        let url = format!("{}{after}", fixture.url);
        let page = distant.browser.new_page(&url).await.unwrap();
        let added = Expectation::url_contains("/added");
        page.wait_until(added).await.unwrap();
        if page.act(Action::back()).await.is_err() {
            lost.push(after);
        }
        distant.browser.close_tab(page.target_id()).await.unwrap();
    }
    assert!(lost.is_empty(), "no way back after {lost:?} ms");
    distant.close().await;
}
