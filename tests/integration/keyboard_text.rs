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
        page.eval("document.querySelector('#field').value='';events=[]")
            .no_await()
            .discard()
            .await
            .unwrap();
        page.act(eoka::Action::press_key(key))
            .expect(value("#field", expected))
            .await
            .unwrap();
        let value: String = page
            .eval("document.querySelector('#field').value")
            .no_await()
            .await
            .unwrap();
        assert_eq!(value, expected, "key={key}");
        let events: Vec<Value> = page.eval("events").no_await().await.unwrap();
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
    assert_eq!(
        page.eval::<String>("document.querySelector('#area').value")
            .no_await()
            .await
            .unwrap(),
        "\n"
    );
    page.eval("document.querySelector('#editor').focus();events=[]")
        .no_await()
        .discard()
        .await
        .unwrap();
    page.act(eoka::Action::press_key("o"))
        .expect(value("#editor", "o"))
        .await
        .unwrap();
    assert_eq!(
        page.eval::<String>("document.querySelector('#editor').textContent")
            .no_await()
            .await
            .unwrap(),
        "o"
    );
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
    assert_eq!(
        page.eval::<String>("document.querySelector('#field').value")
            .no_await()
            .await
            .unwrap(),
        "Oo"
    );
    page.act(eoka::Action::press_key("ControlOrMeta+A"))
        .await
        .unwrap();
    assert_eq!(
        page.eval::<String>("document.querySelector('#field').value")
            .no_await()
            .await
            .unwrap(),
        "Oo"
    );
    page.act(eoka::Action::press_key("Backspace"))
        .await
        .unwrap();
    assert_eq!(
        page.eval::<String>("document.querySelector('#field').value")
            .no_await()
            .await
            .unwrap(),
        ""
    );
    page.keyboard().down("o").await.unwrap();
    assert!(attached.keyboard().down("o").await.is_err());
    attached.release_all_inputs().await.unwrap();
    assert_eq!(
        page.eval::<String>("document.querySelector('#field').value")
            .no_await()
            .await
            .unwrap(),
        "o"
    );
    page.eval("document.querySelector('#field').value='';events=[];document.addEventListener('keydown',event=>{if(event.key==='q')event.preventDefault()})").no_await().discard().await.unwrap();
    page.act(eoka::Action::press_key("q")).await.unwrap();
    assert_eq!(
        page.eval::<String>("document.querySelector('#field').value")
            .no_await()
            .await
            .unwrap(),
        ""
    );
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
    assert_eq!(
        page.eval::<String>("document.querySelector('#field').value")
            .no_await()
            .await
            .unwrap(),
        "zok"
    );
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

    page.eval("document.querySelector('#field').value='';events=[]")
        .no_await()
        .discard()
        .await
        .unwrap();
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

    page.eval("document.querySelector('#field').value='';events=[]")
        .no_await()
        .discard()
        .await
        .unwrap();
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

    page.eval("document.querySelector('#field').value='';events=[]")
        .no_await()
        .discard()
        .await
        .unwrap();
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

    page.eval("document.querySelector('#field').value='';events=[]")
        .no_await()
        .discard()
        .await
        .unwrap();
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
    page.eval("document.querySelector('#field').value='';events=[]")
        .no_await()
        .discard()
        .await
        .unwrap();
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
    // typing shortens the gaps so the fill still lands inside 6s.
    let text = "word ".repeat(80);
    let started = std::time::Instant::now();
    let receipt = page
        .locator("#area")
        .fill(text.as_str())
        .timeout(std::time::Duration::from_secs(6))
        .await
        .unwrap();
    assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
    assert!(started.elapsed() < std::time::Duration::from_secs(6));
    browser.close().await.unwrap();
}
