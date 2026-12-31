//! Text typed into a field that already holds some, and text that a field
//! keeps in another form than it was given.

use crate::support::{self, HttpFixture};
use eoka::{Action, ActionOutcome, ClickEffect, ErrorCode, InputMode, LocatorSpec, Page, Result};
use std::time::Duration;

const MODES: [InputMode; 3] = [InputMode::Human, InputMode::Sequential, InputMode::Bulk];
/// Long enough that a click into its field lands in the middle of it.
const LONG: &str = "The quick brown fox jumps over the lazy dog and runs";

async fn show(page: &Page, html: &str) {
    let html = serde_json::to_string(html).unwrap();
    let script =
        format!("document.body.innerHTML = {html}; window.t = document.querySelector('#t')");
    page.eval(&script).discard().await.unwrap();
}

async fn run(page: &Page, script: &str) {
    page.eval(script).discard().await.unwrap();
}

async fn type_text(page: &Page, text: &str, mode: InputMode) {
    page.act(Action::Type {
        target: Some(LocatorSpec::css("#t")),
        text: text.into(),
        input_mode: Some(mode),
    })
    .await
    .unwrap();
}

async fn held(page: &Page) -> String {
    let held: String = page.eval("t.value ?? t.innerText").await.unwrap();
    held.replace('\u{a0}', " ").trim_end().to_owned()
}

// The text landed where the click fell, or at the start.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn typed_text_goes_behind_what_the_field_holds() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let hebrew = "\u{5e9}\u{5dc}\u{5d5}\u{5dd} ".repeat(8) + "\u{5e9}";
    for (html, text, want) in [
        (format!("<input id=t value='{LONG}'>"), "X", format!("{LONG}X")),
        (format!("<input id=t dir=rtl value='{hebrew}'>"), "\u{5dc}", format!("{hebrew}\u{5dc}")),
        ("<input id=t type=email value='jane.example.long@example'>".into(), ".com", "jane.example.long@example.com".into()),
        ("<input id=t type=number value=123456789012345678>".into(), "9", "1234567890123456789".into()),
        (format!("<textarea id=t rows=5>{LONG}\n{LONG}\nlast line</textarea>"), "X", format!("{LONG}\n{LONG}\nlast lineX")),
        (format!("<div id=t contenteditable>{LONG}<div>last line</div></div>"), "X", format!("{LONG}\nlast lineX")),
        ("<div id=t contenteditable></div>".into(), "X", "X".into()),
        // The page keeps End to itself.
        (format!("<input id=t value='{LONG}' onkeydown='if (event.key.length > 1) event.preventDefault()'>"), "X", format!("{LONG}X")),
    ] {
        for mode in MODES {
            show(&page, &html).await;
            type_text(&page, text, mode).await;
            assert_eq!(held(&page).await, want, "{mode:?} {html}");
        }
    }
    // The label takes the click.
    let label = "<style>#t, label { position: absolute; left: 20px; top: 20px; width: 300px; height: 20px }</style>";
    show(
        &page,
        &format!("{label}<input id=t value='{LONG}'><label for=t></label>"),
    )
    .await;
    type_text(&page, "X", InputMode::Human).await;
    assert_eq!(held(&page).await, format!("{LONG}X"));
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn typed_text_goes_where_the_page_or_the_caller_put_the_caret() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let phone = "<input id=t style='width:220px' value='+1 (555) 123-45__'>";
    for (html, script, want) in [
        // The field has the focus already.
        ("<input id=t value=abcdef>", "t.focus(); t.setSelectionRange(3, 3)", "abc9def"),
        ("<div id=t contenteditable>abcdef</div>", "t.focus(); getSelection().collapse(t.firstChild, 3)", "abc9def"),
        // It had it before, but not now.
        ("<input id=t value=abcdef><input id=u>", "t.focus(); t.setSelectionRange(3, 3); u.focus()", "abcdef9"),
        // The page places the caret, or selects the text to be replaced.
        ("<input id=t value='12 kg'>", "t.onfocus = t.onclick = () => t.setSelectionRange(2, 2)", "129 kg"),
        ("<input id=t value=12345>", "t.onfocus = t.onclick = () => t.select()", "9"),
        ("<input id=t type=number value=12345>", "t.onfocus = t.onclick = () => t.select()", "9"),
        // It shows other text while the field has the focus.
        ("<input id=t value='1,234'>", "t.onfocus = () => { t.value = '1234 EUR'; t.setSelectionRange(4, 4) }; t.onclick = () => t.setSelectionRange(4, 4)", "12349 EUR"),
        // A mask's blanks are not text.
        (phone, "", "+1 (555) 123-459__"),
    ] {
        for mode in MODES {
            show(&page, html).await;
            run(&page, script).await;
            type_text(&page, "9", mode).await;
            assert_eq!(held(&page).await, want, "{mode:?} {html}");
        }
    }
    browser.close().await.unwrap();
}

// The caret moves by a key, as a person's does, and only if it has to.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_person_appends_with_the_end_key() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let (line, document) = if cfg!(target_os = "macos") {
        (["Meta", "ArrowRight"], ["Meta", "ArrowDown"])
    } else {
        (["", "End"], ["Control", "End"])
    };
    let log = "window.keys = []; window.odd = [];
        for (const type of ['keydown', 'select', 'focusin', 'input'])
            t.addEventListener(type, e => {
                if (type === 'keydown') keys.push(e.key);
                if (type === 'select' || !e.isTrusted) odd.push(type);
            })";
    for (html, moves) in [
        (format!("<input id=t value='{LONG}'>"), line),
        (format!("<textarea id=t>{LONG}</textarea>"), document),
        (format!("<div id=t contenteditable>{LONG}</div>"), document),
        ("<input id=t>".to_owned(), ["", ""]),
        // End would set this number to its highest.
        (
            "<input id=t role=spinbutton value=123456789012345678901234567890>".to_owned(),
            ["", ""],
        ),
    ] {
        show(&page, &html).await;
        run(&page, log).await;
        let before = held(&page).await;
        type_text(&page, "z", InputMode::Human).await;
        assert_eq!(held(&page).await, format!("{before}z"), "{html}");
        let (keys, odd): (Vec<String>, Vec<String>) = page.eval("[keys, odd]").await.unwrap();
        let wanted: Vec<&str> = moves
            .into_iter()
            .chain(["z"])
            .filter(|key| !key.is_empty())
            .collect();
        assert_eq!(keys, wanted, "{html}");
        assert!(odd.is_empty(), "{html}: {odd:?}");
    }
    browser.close().await.unwrap();
}

async fn fill(
    page: &Page,
    value: &str,
    input_mode: Option<InputMode>,
) -> Result<eoka::ActionReceipt> {
    page.act(Action::Fill {
        target: LocatorSpec::css("#t"),
        value: value.into(),
        input_mode,
    })
    .await
}

// The Tab key left the field: it held "a", and the fill failed.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_fill_keeps_its_tabs() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    for html in [
        "<input id=t><input id=u>",
        "<textarea id=t>old</textarea><input id=u>",
        "<div id=t contenteditable style='white-space:pre-wrap'>old</div><input id=u>",
    ] {
        for mode in MODES {
            show(&page, html).await;
            let receipt = fill(&page, "a\tb", Some(mode)).await.unwrap();
            assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
            assert_eq!(held(&page).await, "a\tb", "{mode:?} {html}");
        }
    }
    // Typing still presses the key.
    show(&page, "<input id=t><input id=u>").await;
    type_text(&page, "a\t", InputMode::Sequential).await;
    let state: String = page
        .eval("t.value + document.activeElement.id")
        .await
        .unwrap();
    assert_eq!(state, "au");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_fill_accepts_the_same_text_in_another_encoding() {
    let browser = support::launch(|config| config.mode = eoka::Mode::Plain).await;
    let page = browser.new_blank_page().await.unwrap();
    let compose = "<input id=t oninput='this.value = this.value.normalize(\"NFC\")'>";
    let capitals = "<input id=t oninput='this.value = this.value.toUpperCase()'>";
    let email = "<input id=t type=email>";
    for (html, text, shown) in [
        (compose, "Cafe\u{301}", "Caf\u{e9}"),
        (capitals, "Stra\u{df}e", "STRASSE"),
        (email, " a@b.cz ", "a@b.cz"),
        (
            email,
            "jan@p\u{159}\u{ed}klad.cz",
            "jan@xn--pklad-zsa96e.cz",
        ),
    ] {
        show(&page, html).await;
        let receipt = fill(&page, text, None).await.unwrap();
        assert_eq!(receipt.effect, Some(ClickEffect::ValueChange), "{text}");
        assert_eq!(held(&page).await, shown);
    }
    for (html, text) in [
        // Another accent, another domain, another name.
        (
            "<input id=t oninput='this.value = this.value.replace(\"\u{301}\", \"\u{300}\")'>",
            "Cafe\u{301}",
        ),
        (
            "<input id=t type=email oninput='this.value = \"jan@xn--mnchen-3ya.de\"'>",
            "jan@p\u{159}\u{ed}klad.cz",
        ),
        (
            "<input id=t type=email oninput='this.value = \"jo@xn--mnchen-3ya.de\"'>",
            "jan@m\u{fc}nchen.de",
        ),
        // Spaces may matter in other fields, and any change in a password.
        (
            "<input id=t oninput='this.value = this.value.trim()'>",
            " ab",
        ),
        (
            "<input id=t type=password oninput='this.value = this.value.normalize(\"NFC\")'>",
            "Cafe\u{301}",
        ),
    ] {
        show(&page, html).await;
        let error = page
            .locator("#t")
            .fill(text)
            .timeout(Duration::from_secs(10))
            .await
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::ValueMismatch, "{html}");
    }
    browser.close().await.unwrap();
}

// Chrome puts the caret of an autofocused input before its text.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn typed_text_goes_behind_that_of_an_autofocused_input() {
    let browser = support::browser().await;
    for (html, text, want) in [
        ("<input id=t value=query autofocus>", "X", "queryX"),
        ("<input id=t type=number value=12 autofocus>", "9", "129"),
        (
            "<input id=t type=email value='a@b' autofocus>",
            ".co",
            "a@b.co",
        ),
        // The place for a reply.
        (
            "<textarea id=t autofocus>&gt; quoted</textarea>",
            "X",
            "X> quoted",
        ),
    ] {
        let site = support::HttpFixture::html(html).await;
        for mode in MODES {
            // Its own page: Chrome counts input to one before it as a touch.
            let page = browser.new_page(&site.url).await.unwrap();
            let focused = "(async()=>{while(!document.activeElement.id)await new Promise(requestAnimationFrame);window.t=document.activeElement})()";
            run(&page, focused).await;
            type_text(&page, text, mode).await;
            assert_eq!(held(&page).await, want, "{mode:?} {html}");
        }
    }
    browser.close().await.unwrap();
}

// Only one window has the focus of the system.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn typed_text_goes_behind_the_old_in_a_window_behind_another() {
    let browser = support::launch(|c| c.launch.headless = false).await;
    let (first, second) = (browser.new_context(), browser.new_context());
    let (first, second) = (first.await.unwrap(), second.await.unwrap());
    let pages = [
        first.new_blank_page().await.unwrap(),
        second.new_blank_page().await.unwrap(),
    ];
    for page in &pages {
        for framed in [false, true] {
            show(page, "<input id=t value=old>").await;
            if framed {
                show(page, "<iframe srcdoc='<input id=t value=old>'></iframe>").await;
                run(page, "(async()=>{const find=()=>frames[0].document.querySelector('#t');while(!find())await new Promise(done=>setTimeout(done,10));window.t=find()})()").await;
            }
            type_text(page, "X", InputMode::Sequential).await;
            assert_eq!(held(page).await, "oldX", "framed: {framed}");
        }
    }
    browser.close().await.unwrap();
}

// Regression: the Tab moved the focus on, as it should, and the fill then failed
// with `actionability_changed` because the first field had lost it.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_tab_takes_the_rest_of_the_text_to_the_next_field() {
    const FORM: &str =
        "<input id=t value=1><input id=b value=old><button onclick=pressed++>Go</button>
        <input id=c><button onclick=pressed++>End</button><script>pressed = 0</script>";
    let fixture = HttpFixture::html(FORM).await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let held = "[t.value, b.value, c.value, String(pressed)]";
    for mode in [InputMode::Sequential, InputMode::Human] {
        page.goto(&fixture.url).await.unwrap();
        type_text(&page, "2\tx y\t\tz", mode).await;
        let now: [String; 4] = page.eval(held).await.unwrap();
        assert_eq!(now, ["12", "x y", "z", "0"], "{mode:?}");
    }
    // Text never goes to a button, where a space would press it.
    page.goto(&fixture.url).await.unwrap();
    let typed = page.locator("#t").type_text("2\tx\t y").await;
    assert_eq!(typed.unwrap_err().code(), eoka::ErrorCode::InputState);
    let now: [String; 4] = page.eval(held).await.unwrap();
    assert_eq!(now, ["12", "x", "", "0"]);
    browser.close().await.unwrap();
}
