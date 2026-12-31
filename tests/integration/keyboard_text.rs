use crate::support;

use eoka::{Action, Browser, Expectation, InputMode, LocatorSpec, Page};
use serde_json::Value;

/// Fill with trusted key events at irregular intervals; fill verifies the value.
async fn human_fill(page: &Page, selector: &str, value: &str) {
    page.act(Action::Fill {
        target: LocatorSpec::css(selector),
        value: value.into(),
        input_mode: Some(InputMode::Human),
    })
    .options(page.action_options())
    .strict()
    .await
    .unwrap();
}

fn value(target: &str, value: &str) -> Expectation {
    Expectation::Value {
        target: LocatorSpec::css(target),
        value: value.into(),
    }
}

async fn fixture() -> (Browser, Page) {
    let browser = support::pinned(|_| {}).await.unwrap();
    let page = browser.new_blank_page().await.unwrap();
    page.eval(r#"
        document.body.innerHTML='<input id="field" type="search"><textarea id="area"></textarea><div id="editor" contenteditable="true"></div>';
        window.events=[];
        for(const type of ['keydown','keypress','beforeinput','input','keyup']) {
            document.addEventListener(type,event=>events.push({type,key:event.key ?? null,code:event.code ?? null,trusted:event.isTrusted}));
        }
        document.querySelector('#field').focus();
    "#).no_await().discard().await.unwrap();
    (browser, page)
}

async fn reset(page: &Page) {
    page.eval("document.querySelector('#field').value='';events=[]")
        .no_await()
        .discard()
        .await
        .unwrap();
}

async fn field(page: &Page) -> String {
    page.eval("document.querySelector('#field').value")
        .no_await()
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires Chrome; disposable local document"]
async fn printable_keys_emit_native_text_once() {
    let (browser, page) = fixture().await;
    for (key, expected, code) in [
        ("o", "o", "KeyO"),
        ("O", "O", "KeyO"),
        ("7", "7", "Digit7"),
        ("+", "+", "Equal"),
        ("@", "@", "Digit2"),
        ("Space", " ", "Space"),
        (" ", " ", "Space"),
        ("é", "é", ""),
        ("😀", "😀", ""),
        ("Shift+o", "O", "KeyO"),
        ("Shift+1", "!", "Digit1"),
        ("Shift+=", "+", "Equal"),
    ] {
        reset(&page).await;
        page.act(eoka::Action::press_key(key))
            .expect(value("#field", expected))
            .await
            .unwrap();
        let mut events: Vec<Value> = page.eval("events").no_await().await.unwrap();
        // A combination presses its modifier too, around the key.
        if key.starts_with("Shift+") {
            for (event, kind) in [
                (events.remove(0), "keydown"),
                (events.pop().unwrap(), "keyup"),
            ] {
                assert_eq!(
                    (&event["key"], &event["type"]),
                    (&"Shift".into(), &kind.into())
                );
            }
        }
        assert_eq!(
            events
                .iter()
                .map(|event| event["type"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["keydown", "keypress", "beforeinput", "input", "keyup"],
            "key={key}: {events:?}"
        );
        assert!(events.iter().all(|event| event["trusted"] == true));
        assert_eq!(events[0]["key"], expected);
        assert_eq!(events[0]["code"], code);
    }
    page.eval("document.querySelector('#area').focus();events=[]")
        .no_await()
        .discard()
        .await
        .unwrap();
    page.act(eoka::Action::press_key("Enter"))
        .expect(value("#area", "\n"))
        .await
        .unwrap();
    page.eval("document.querySelector('#editor').focus();events=[]")
        .no_await()
        .discard()
        .await
        .unwrap();
    page.act(eoka::Action::press_key("o"))
        .expect(value("#editor", "o"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; disposable local document"]
async fn held_modifiers_shortcuts_and_prevent_default_preserve_native_semantics() {
    let (browser, page) = fixture().await;
    let attached = browser.attach_page(page.target_id()).await.unwrap();
    page.keyboard().down("Shift").await.unwrap();
    attached.keyboard().press("o").await.unwrap();
    attached.keyboard().up("Shift").await.unwrap();
    page.act(eoka::Action::press_key("o")).await.unwrap();
    assert_eq!(field(&page).await, "Oo");
    page.act(eoka::Action::press_key("ControlOrMeta+A"))
        .await
        .unwrap();
    assert_eq!(field(&page).await, "Oo");
    page.act(eoka::Action::press_key("Backspace"))
        .await
        .unwrap();
    assert_eq!(field(&page).await, "");
    page.keyboard().down("o").await.unwrap();
    assert!(attached.keyboard().down("o").await.is_err());
    attached.release_all_inputs().await.unwrap();
    assert_eq!(field(&page).await, "o");
    page.eval("document.querySelector('#field').value='';events=[];document.addEventListener('keydown',event=>{if(event.key==='q')event.preventDefault()})").no_await().discard().await.unwrap();
    page.act(eoka::Action::press_key("q")).await.unwrap();
    assert_eq!(field(&page).await, "");
    let events: Vec<Value> = page.eval("events").no_await().await.unwrap();
    assert_eq!(
        events
            .iter()
            .map(|event| event["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["keydown", "keyup"]
    );
    eoka::stealth::Human::new(&page)
        .press_key("z")
        .await
        .unwrap();
    eoka::stealth::Human::new(&page)
        .type_text("ok")
        .await
        .unwrap();
    assert_eq!(field(&page).await, "zok");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn human_typing_sends_key_events_and_verifies_the_value() {
    let browser = support::launch(|c| c.launch.patch_binary = false).await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<input id=f>';window.keys=[];const f=document.querySelector('#f');for(const t of ['keydown','keyup'])f.addEventListener(t,e=>keys.push([t,e.key,e.code,e.shiftKey,e.isTrusted]))").discard().await.unwrap();
    human_fill(&page, "#f", "Hi 2!").await;
    assert_eq!(
        page.eval::<String>("document.querySelector('#f').value")
            .await
            .unwrap(),
        "Hi 2!"
    );
    let keys: Vec<(String, String, String, bool, bool)> = page.eval("keys").await.unwrap();
    // Five characters, and Shift pressed around each of "H" and "!".
    let count = |event: &str, shift: bool| {
        keys.iter()
            .filter(|k| k.0 == event && (k.1 == "Shift") == shift)
            .count()
    };
    assert_eq!((count("keydown", false), count("keyup", false)), (5, 5));
    assert_eq!((count("keydown", true), count("keyup", true)), (2, 2));
    assert!(keys.iter().all(|k| k.4), "events must be trusted");
    assert!(keys.contains(&("keydown".into(), "H".into(), "KeyH".into(), true, true)));
    assert!(keys.contains(&("keydown".into(), "!".into(), "Digit1".into(), true, true)));
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn human_typing_handles_newlines_and_non_ascii() {
    let browser = support::launch(|_| {}).await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<textarea id=t></textarea>'")
        .discard()
        .await
        .unwrap();
    human_fill(&page, "#t", "café\nnaïve").await;
    assert_eq!(
        page.eval::<String>("document.querySelector('#t').value")
            .await
            .unwrap(),
        "café\nnaïve"
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_invalid_timezone_fails_instead_of_leaking_the_host_zone() {
    let browser = support::launch(|c| {
        c.stealth_mut().unwrap().timezone = eoka::Timezone::Fixed("Not/AZone".into());
    })
    .await;
    assert!(browser.new_blank_page().await.is_err());
    browser.close().await.unwrap();
}

// Regression: Human::type_text sent only `char` events, so pages saw keypress
// and input without keydown/keyup, unlike a real keyboard and InputMode::Human.
#[tokio::test]
#[ignore = "requires Chrome; disposable local document"]
async fn human_typing_sends_full_key_events_on_every_path() {
    let (browser, page) = fixture().await;
    let types = |events: &[Value]| {
        events
            .iter()
            .filter(|event| event["trusted"] == true)
            .map(|event| {
                format!(
                    "{}:{}",
                    event["type"].as_str().unwrap(),
                    event["code"].as_str().unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
    };
    let per_char = |code: &str| {
        ["keydown", "keypress", "beforeinput", "input", "keyup"]
            .iter()
            .map(|t| format!("{t}:{}", if t.contains("input") { "" } else { code }))
            .collect::<Vec<_>>()
    };
    let expected = [per_char("KeyA"), per_char("KeyB")].concat();

    reset(&page).await;
    eoka::stealth::Human::new(&page)
        .type_text("ab")
        .await
        .unwrap();
    let human: Vec<Value> = page.eval("events").no_await().await.unwrap();
    assert_eq!(
        types(&human),
        expected,
        "eoka::stealth::Human::new(&page).type_text"
    );

    reset(&page).await;
    page.act(Action::Type {
        target: Some(LocatorSpec::css("#field")),
        text: "ab".into(),
        input_mode: Some(InputMode::Human),
    })
    .options(eoka::ActionOptions::expecting(value("#field", "ab")))
    .strict()
    .await
    .unwrap();
    let action: Vec<Value> = page.eval("events").no_await().await.unwrap();
    assert_eq!(
        types(&action),
        expected,
        "Action::Type with InputMode::Human"
    );
    browser.close().await.unwrap();
}

// Capitals used to arrive with shiftKey set but no Shift key ever pressed.
#[tokio::test]
#[ignore = "requires Chrome; disposable local document"]
async fn human_capitals_press_shift_around_the_key() {
    let (browser, page) = fixture().await;
    let keys = |events: &[Value]| {
        events
            .iter()
            .filter(|e| matches!(e["type"].as_str(), Some("keydown" | "keyup")))
            .map(|e| {
                format!(
                    "{}:{}",
                    e["type"].as_str().unwrap(),
                    e["key"].as_str().unwrap()
                )
            })
            .collect::<Vec<_>>()
    };
    let expected = [
        "keydown:Shift",
        "keydown:A",
        "keyup:A",
        "keyup:Shift",
        "keydown:b",
        "keyup:b",
    ];

    reset(&page).await;
    eoka::stealth::Human::new(&page)
        .type_text("Ab")
        .await
        .unwrap();
    let human: Vec<Value> = page.eval("events").no_await().await.unwrap();
    assert_eq!(
        keys(&human),
        expected,
        "eoka::stealth::Human::new(&page).type_text"
    );

    reset(&page).await;
    page.act(Action::Type {
        target: Some(LocatorSpec::css("#field")),
        text: "Ab".into(),
        input_mode: Some(InputMode::Human),
    })
    .options(eoka::ActionOptions::expecting(value("#field", "Ab")))
    .strict()
    .await
    .unwrap();
    let action: Vec<Value> = page.eval("events").no_await().await.unwrap();
    assert_eq!(keys(&action), expected, "InputMode::Human");

    // A caller already holding Shift keeps it; typing does not press it again.
    reset(&page).await;
    page.keyboard().down("Shift").await.unwrap();
    eoka::stealth::Human::new(&page)
        .type_text("A")
        .await
        .unwrap();
    page.keyboard().up("Shift").await.unwrap();
    let held: Vec<Value> = page.eval("events").no_await().await.unwrap();
    assert_eq!(
        keys(&held),
        ["keydown:Shift", "keydown:A", "keyup:A", "keyup:Shift"]
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; textarea fixture"]
async fn default_typing_speeds_up_to_fit_a_long_text_in_the_deadline() {
    let (browser, page) = fixture().await;
    // 400 characters take ~95s at a person's pace; a stealth page's default
    // typing shortens the gaps so the fill still lands inside 15s. Less
    // would test how fast the machine sends 800 key events.
    let text = "word ".repeat(80);
    let started = std::time::Instant::now();
    let receipt = page
        .locator("#area")
        .fill(text.as_str())
        .timeout(std::time::Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
    assert!(started.elapsed() < std::time::Duration::from_secs(15));
    browser.close().await.unwrap();
}

/// Bulk text goes in through a page that logs its events.
async fn bulk_fill(page: &Page, target: LocatorSpec, value: &str) -> eoka::Result<()> {
    page.act(Action::Fill {
        target,
        value: value.into(),
        input_mode: Some(InputMode::Bulk),
    })
    .await
    .map(drop)
}

const LOG_AREA: &str = "<body><textarea id=t>old</textarea><script>
    const events = [];
    for (const type of ['beforeinput', 'textInput', 'input'])
        t.addEventListener(type, e => events.push([type, e.isTrusted, (e.data ?? '').length]));
</script>";

// `Input.insertText` alone inserts line by line, two input events a line,
// each slower than the last: 4,000 lines missed the default deadline.
#[tokio::test]
#[ignore = "requires Chrome; textarea fixture"]
async fn bulk_text_with_many_lines_is_one_trusted_edit() {
    let browser = support::pinned(|_| {}).await.unwrap();
    let url = format!("data:text/html,{LOG_AREA}");
    let page = browser.new_page(&url).await.unwrap();
    let line = "a <b>x</b> &amp; & \"q\"\t\u{a0} two  spaces \u{1f600}</textarea>";
    let text = format!("\n\n{}  \n\n", format!("{line}\n").repeat(1_000));
    bulk_fill(&page, LocatorSpec::css("#t"), &text)
        .await
        .unwrap();
    let held: String = page.eval("t.value").await.unwrap();
    assert!(held == text, "{} characters", held.len());
    let events: Vec<(String, bool, usize)> = page.eval("events").await.unwrap();
    let length = text.encode_utf16().count();
    // A page can still see the whole text first, and refuse it.
    assert_eq!(
        events,
        [
            ("beforeinput".to_owned(), true, length),
            ("textInput".to_owned(), true, length),
            ("input".to_owned(), true, 0),
        ]
    );
    page.act(Action::press_key("ControlOrMeta+Z"))
        .expect(value("#t", "old"))
        .await
        .unwrap();
    // The same inside a frame, whose own document takes the text.
    let frame = "document.body.innerHTML = '<iframe></iframe>';
        const inner = document.querySelector('iframe').contentDocument;
        inner.body.innerHTML = '<textarea id=inner></textarea>';
        inner.querySelector('textarea').oninput = () => events.push(['frame', true, 0]);
        events.length = 0;";
    page.eval(frame).discard().await.unwrap();
    bulk_fill(&page, LocatorSpec::css("#inner"), &text)
        .await
        .unwrap();
    let edits: Vec<(String, bool, usize)> = page.eval("events").await.unwrap();
    assert_eq!(edits, [("frame".to_owned(), true, 0)]);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; textarea fixture"]
async fn bulk_text_with_many_lines_respects_the_page() {
    let browser = support::pinned(|_| {}).await.unwrap();
    let url = format!("data:text/html,{LOG_AREA}");
    let page = browser.new_page(&url).await.unwrap();
    let area = || LocatorSpec::css("#t");
    let text = "word\n".repeat(300);
    // Input the page rewrites, as controlled inputs do.
    let rewrite = "t.oninput = () => { t.value = t.value.toUpperCase() }";
    page.eval(rewrite).discard().await.unwrap();
    let error = bulk_fill(&page, area(), &text).await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::ValueMismatch);
    let held: String = page.eval("t.value").await.unwrap();
    assert_eq!(held, text.to_uppercase());
    // A length limit cuts the text; HTML has no NUL, so that text goes the
    // slow way whole.
    let limit = "t.oninput = null; t.value = ''; t.maxLength = 12";
    page.eval(limit).discard().await.unwrap();
    bulk_fill(&page, area(), &text).await.unwrap_err();
    let held: String = page.eval("t.value").await.unwrap();
    assert_eq!(held, "word\nword\nwo");
    let unlimited = "t.removeAttribute('maxlength')";
    page.eval(unlimited).discard().await.unwrap();
    let nul = "a\0b\n".repeat(300);
    bulk_fill(&page, area(), &nul).await.unwrap();
    // A page that refuses the text gets none of it, and typing still works.
    let refuse = "t.value = ''; t.addEventListener('beforeinput', e => { if (e.data?.length > 1) e.preventDefault() })";
    page.eval(refuse).discard().await.unwrap();
    bulk_fill(&page, area(), &text).await.unwrap_err();
    assert_eq!(page.eval::<String>("t.value").await.unwrap(), "");
    page.act(Action::press_key("x"))
        .expect(value("#t", "x"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

// The one-edit insertion is an HTML sink, which Trusted Types refuses and
// reports to the page.
#[tokio::test]
#[ignore = "requires Chrome; Trusted Types fixture"]
async fn bulk_text_with_many_lines_raises_no_trusted_types_violation() {
    let browser = support::pinned(|_| {}).await.unwrap();
    let url = "data:text/html,<meta http-equiv=content-security-policy content=\"require-trusted-types-for 'script'\"><body><textarea id=t></textarea><script>let violations = 0; document.addEventListener('securitypolicyviolation', () => violations++)</script>";
    let page = browser.new_page(url).await.unwrap();
    let text = "word\n".repeat(300);
    bulk_fill(&page, LocatorSpec::css("#t"), &text)
        .await
        .unwrap();
    assert_eq!(page.eval::<u32>("violations").await.unwrap(), 0);
    browser.close().await.unwrap();
}

// The fill read `textContent`, which has no line breaks, and reported
// `value_mismatch` though the editor held the text.
#[tokio::test]
#[ignore = "requires Chrome; contenteditable fixture"]
async fn multi_line_fills_of_an_editor_verify_its_lines() {
    let browser = support::pinned(|_| {}).await.unwrap();
    let page = browser.new_blank_page().await.unwrap();
    let editor = || LocatorSpec::css("#e");
    let fill = |text: &str, mode| {
        page.act(Action::Fill {
            target: editor(),
            value: text.into(),
            input_mode: Some(mode),
        })
    };
    for html in ["", "<p>old</p><p>text</p>"] {
        for mode in [InputMode::Bulk, InputMode::Sequential, InputMode::Human] {
            let reset =
                format!("document.body.innerHTML = '<div id=e contenteditable>{html}</div>'");
            page.eval(&reset).discard().await.unwrap();
            let text = "Hi Ann,\n\n  See  you.\nBob";
            let receipt = fill(text, mode).await.unwrap();
            assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
            page.wait_until(value("#e", text)).await.unwrap();
            let again = fill(text, mode).await.unwrap();
            assert!(again.already_satisfied, "{html}");
        }
    }
    // Text that is really different still fails: joined, split or spaced lines.
    for (html, wanted) in [
        ("ab", "a\nb"),
        ("a<div>b</div>", "a\n\nb"),
        ("a<div><br></div><div>b</div>", "a\nb"),
        ("<p>a</p><p>c</p>", "a\nb"),
    ] {
        let keep = format!(
            "document.body.innerHTML = '<div id=e contenteditable></div>'; e.oninput = () => {{ e.innerHTML = '{html}' }}"
        );
        page.eval(&keep).discard().await.unwrap();
        let error = fill(wanted, InputMode::Bulk).await.unwrap_err();
        assert_eq!(error.code(), eoka::ErrorCode::ValueMismatch, "{html}");
    }
    // "a" and "b" on two lines are not the "ab" their `textContent` reads.
    page.eval("document.body.innerHTML = '<div id=e contenteditable>a<div>b</div></div>'")
        .discard()
        .await
        .unwrap();
    fill("ab", InputMode::Bulk).await.unwrap();
    assert_eq!(page.eval::<String>("e.innerText").await.unwrap(), "ab");
    browser.close().await.unwrap();
}

/// Records every key and input event of the document it runs in.
const RECORD_KEYS: &str = "document.body.innerHTML='<input id=f><div id=e contenteditable></div>';window.keys=[];for(const t of ['keydown','keypress','beforeinput','input','keyup'])document.addEventListener(t,e=>keys.push([t,e.key??e.data,e.code??'',e.shiftKey??false,e.location??0,e.isTrusted].join(' ')))";

// Machine-speed typing skips a person's waits around Shift, not its events.
#[tokio::test]
#[ignore = "requires Chrome; local cross-site iframe"]
async fn machine_speed_capitals_press_shift_in_fields_editors_and_frames() {
    let mut fixture = support::HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        support::Response::html(&match request.target.as_str() {
            "/" => format!("<iframe src='http://b.test:{port}/frame'></iframe>"),
            _ => "<p>frame</p>".to_owned(),
        })
    })
    .await;
    fixture.url = format!("http://a.test:{}/", fixture.port());
    let browser = support::site_isolated_browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let child = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let frames = page.frames().await.unwrap_or_default();
            // The iframe may still move to its own process: wait for its text.
            if let Some(child) = frames.iter().find(|f| f.info.url.ends_with("/frame")) {
                let id = child.info.id.clone();
                let text = page
                    .eval::<String>("document.body?.textContent ?? ''")
                    .frame(eoka::Frame::Id(id.clone()))
                    .await;
                if text.is_ok_and(|text| text == "frame") {
                    return id;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let mut expected = Vec::new();
    for (key, code, shift) in [
        ("A", "KeyA", true),
        ("b", "KeyB", false),
        ("!", "Digit1", true),
    ] {
        if shift {
            expected.push("keydown Shift ShiftLeft true 1 true".to_owned());
        }
        for event in ["keydown", "keypress"] {
            expected.push(format!("{event} {key} {code} {shift} 0 true"));
        }
        for event in ["beforeinput", "input"] {
            expected.push(format!("{event} {key}  false 0 true"));
        }
        expected.push(format!("keyup {key} {code} {shift} 0 true"));
        if shift {
            expected.push("keyup Shift ShiftLeft false 1 true".to_owned());
        }
    }
    // The frame first: recording replaces its document's body.
    for frame in [Some(child), None] {
        let run = |script: &str| {
            let eval = page.eval::<Value>(script);
            match frame.clone() {
                Some(id) => eval.frame(eoka::Frame::Id(id)),
                None => eval,
            }
        };
        run(&format!("{RECORD_KEYS};null")).await.unwrap();
        for selector in ["#f", "#e"] {
            run("keys=[]").await.unwrap();
            let mut target = LocatorSpec::css(selector);
            if let Some(id) = &frame {
                target = target.in_frame(id.clone());
            }
            page.act(Action::Type {
                target: Some(target),
                text: "Ab!".into(),
                input_mode: Some(InputMode::Sequential),
            })
            .await
            .unwrap();
            let keys = run("keys").await.unwrap();
            assert_eq!(
                keys,
                Value::from(expected.clone()),
                "{selector} in {frame:?}"
            );
        }
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_timeout_among_machine_speed_capitals_leaves_no_key_down() {
    let browser = support::pinned(|c| c.mode = eoka::Mode::Plain)
        .await
        .unwrap();
    let page = browser.new_blank_page().await.unwrap();
    page.eval(RECORD_KEYS).discard().await.unwrap();
    for _ in 0..5 {
        page.eval("f.value='';keys=[]").discard().await.unwrap();
        page.locator("#f")
            .fill("A".repeat(20_000))
            .timeout(std::time::Duration::from_millis(500))
            .await
            .unwrap_err();
        // The next action waits for the release, and types without Shift.
        page.act(Action::press_key("z")).await.unwrap();
        let keys: Vec<String> = page.eval("keys").await.unwrap();
        for key in ["Shift", "A"] {
            let last = keys.iter().rfind(|event| {
                event.starts_with(&format!("keydown {key} "))
                    || event.starts_with(&format!("keyup {key} "))
            });
            assert!(
                last.is_none_or(|event| event.starts_with("keyup")),
                "{key} stayed down: {last:?}"
            );
        }
        assert!(keys.contains(&"keydown z KeyZ false 0 true".to_owned()));
    }
    browser.close().await.unwrap();
}

// A plain fill of 15,000 characters, a key press each, missed the default deadline.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_plain_fill_of_very_long_text_presses_no_keys() {
    let browser = support::pinned(|config| config.mode = eoka::Mode::Plain)
        .await
        .unwrap();
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<textarea id=e>old</textarea>';window.keys=0;e.onkeydown=()=>keys++")
        .discard()
        .await
        .unwrap();
    let text = "A paragraph, \u{e9} & <b>. ".repeat(300);
    let receipt = page.locator("#e").fill(text.clone()).await.unwrap();
    assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
    let (keys, value): (usize, String) = page
        .eval("[keys, document.querySelector('#e').value]")
        .await
        .unwrap();
    assert_eq!(keys, 0);
    assert_eq!(value, text);
    browser.close().await.unwrap();
}

// At a person's pace, sped up to the machine's, it stopped at the deadline with
// a part of the text in the field.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_text_that_cannot_be_typed_in_time_is_pasted_after_a_click() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<textarea id=e>old</textarea>';window.seen=[];e.onclick=()=>seen.push('click');e.onkeypress=()=>seen.push('key')")
        .discard()
        .await
        .unwrap();
    let text = "A paragraph, \u{e9} & <b>. ".repeat(500);
    let fill = page.locator("#e").fill(text.clone());
    let receipt = fill
        .timeout(std::time::Duration::from_secs(20))
        .await
        .unwrap();
    assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
    let (seen, value): (Vec<String>, String) = page
        .eval("[seen, document.querySelector('#e').value]")
        .await
        .unwrap();
    assert_eq!(seen, ["click"]);
    assert_eq!(value, text);
    browser.close().await.unwrap();
}

// 800 lines of text, a key press per character, missed the default deadline.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_plain_fill_of_very_many_lines_presses_no_keys() {
    let browser = support::pinned(|config| config.mode = eoka::Mode::Plain)
        .await
        .unwrap();
    let page = browser.new_blank_page().await.unwrap();
    let fill = |lines: usize, input_mode| {
        page.act(Action::Fill {
            target: LocatorSpec::css("#e"),
            value: "\n".repeat(lines) + "end",
            input_mode,
        })
    };
    for (lines, input_mode, keys) in [
        (200, None, 203),
        (201, None, 0),
        (201, Some(InputMode::Sequential), 204),
        (800, None, 0),
    ] {
        page.eval("document.body.innerHTML='<textarea id=e>old</textarea>';window.keys=0;window.inputs=0;e.onkeydown=()=>keys++;e.oninput=()=>inputs++")
            .discard()
            .await
            .unwrap();
        let receipt = fill(lines, input_mode).await.unwrap();
        assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
        let seen: (usize, usize, usize) = page
            .eval("[keys, inputs, document.querySelector('#e').value.length]")
            .await
            .unwrap();
        assert_eq!(
            seen,
            (keys, keys.max(1), lines + 3),
            "{lines} {input_mode:?}"
        );
    }
    browser.close().await.unwrap();
}
