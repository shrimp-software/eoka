use crate::support;
use std::time::Duration;

use eoka::{Action, ActionOptions, ActionOutcome, DispatchState, Expectation, LocatorSpec};

/// Stealth pages click and type at a person's pace: the first click starts
/// from a random point (~1.5s), so 2s left macOS CI too little room.
fn options() -> ActionOptions {
    ActionOptions::default().with_timeout(std::time::Duration::from_secs(5))
}

#[tokio::test]
#[ignore = "requires Chrome; nested scrolling fixture"]
async fn clicks_scroll_nested_clipping_containers_and_still_reject_overlays() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML=`<div id=outer style='width:160px;height:100px;overflow:auto'><div style='width:500px;height:500px;padding:120px 0 0 180px;box-sizing:border-box'><div id=inner style='width:140px;height:80px;overflow:auto'><div style='width:400px;height:350px;padding:200px 0 0 200px;box-sizing:border-box'><button id=go>Go</button></div></div></div></div><p id=status>ready</p>`;window.hits=0;document.querySelector('#go').onclick=()=>{window.hits++;document.querySelector('#status').textContent='done'}").discard().await.unwrap();
    let receipt = page
        .locator("#go")
        .click()
        .options(options().with_expect(Some(Expectation::Text {
            target: LocatorSpec::css("#status"),
            value: "done".into(),
            matching: eoka::TextMatch::Exact,
        })))
        .strict()
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    assert_eq!(page.eval::<u32>("window.hits").await.unwrap(), 1);
    assert!(page.eval::<bool>("['outer','inner'].every(id=>{const e=document.getElementById(id);return e.scrollTop>0&&e.scrollLeft>0})").await.unwrap());

    page.eval("document.body.insertAdjacentHTML('beforeend',`<div style='position:fixed;inset:0;background:white;z-index:9999'></div>`)").discard().await.unwrap();
    let error = page
        .act(Action::Click {
            target: LocatorSpec::css("#go"),
            pace: Some(eoka::Pace::Native),
            count: eoka::ClickCount::Single,
        })
        .options(options().with_timeout(std::time::Duration::from_millis(200)))
        .await
        .unwrap_err();
    assert!(
        matches!(error.receipt(), Some(receipt) if receipt.outcome == ActionOutcome::NotDispatched)
    );
    assert_eq!(page.eval::<u32>("window.hits").await.unwrap(), 1);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; native input fixture"]
async fn native_temporal_fills_validate_values_emit_events_and_allow_clearing() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    for (kind, requested, expected) in [
        ("date", "2026-10-12", "2026-10-12"),
        ("time", "14:30", "14:30"),
        ("datetime-local", "2026-10-12T14:30:00", "2026-10-12T14:30"),
        ("month", "2026-10", "2026-10"),
        ("week", "2026-W42", "2026-W42"),
    ] {
        page.eval(&format!("document.body.innerHTML='<label>When <input id=field required type={kind}></label>';window.events=[];for(const event of ['input','change'])document.querySelector('#field').addEventListener(event,()=>window.events.push(event))")).discard().await.unwrap();
        let receipt = page
            .locator(LocatorSpec::role_named("textbox", "When"))
            .fill(requested)
            .options(options())
            .strict()
            .await
            .unwrap();
        assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete, "{kind}");
        assert_eq!(
            page.eval::<String>("document.querySelector('#field').value")
                .await
                .unwrap(),
            expected,
            "{kind}"
        );
        assert_eq!(
            page.eval::<Vec<String>>("window.events").await.unwrap(),
            ["input", "change"],
            "{kind}"
        );
        let receipt = page
            .locator("#field")
            .fill(requested)
            .options(options())
            .strict()
            .await
            .unwrap();
        assert!(receipt.already_satisfied, "{kind}");
        assert_eq!(receipt.dispatch, DispatchState::NotSent);

        let error = page
            .locator("#field")
            .fill("invalid")
            .options(options())
            .strict()
            .await
            .unwrap_err();
        assert!(
            matches!(error.receipt(), Some(receipt) if error.code() == "invalid_input_value" && receipt.dispatch==DispatchState::NotSent)
        );
        assert!(
            error.to_string().contains(&format!("type={kind} takes")),
            "{error}"
        );
        assert_eq!(
            page.eval::<String>("document.querySelector('#field').value")
                .await
                .unwrap(),
            expected
        );
        assert_eq!(page.eval::<usize>("window.events.length").await.unwrap(), 2);

        page.locator("#field")
            .fill("")
            .options(options())
            .strict()
            .await
            .unwrap();
        assert_eq!(
            page.eval::<String>("document.querySelector('#field').value")
                .await
                .unwrap(),
            ""
        );
        assert_eq!(
            page.eval::<Vec<String>>("window.events").await.unwrap(),
            ["input", "change", "input", "change"]
        );
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; unsupported input fixture"]
async fn unsupported_input_reports_an_error_before_dispatch() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval(
        "document.body.innerHTML='<input id=checkbox type=checkbox><input id=date type=date><select id=pick><option>a</option></select><input id=file type=file>'",
    )
    .discard()
    .await
    .unwrap();
    let fill = |id: &str| Action::Fill {
        target: LocatorSpec::css(id),
        value: "a".into(),
        input_mode: Default::default(),
    };
    for (action, hint) in [
        (fill("#checkbox"), "clicking"),
        (
            Action::Type {
                target: Some(LocatorSpec::css("#date")),
                text: "2026-10-12".into(),
                input_mode: Default::default(),
            },
            "use fill",
        ),
        (fill("#pick"), "select_by_label"),
        (fill("#file"), "upload"),
    ] {
        // A control that can never take text fails at once, not at the deadline.
        let started = std::time::Instant::now();
        let error = page
            .act(action)
            .options(ActionOptions::default().with_timeout(Duration::from_secs(10)))
            .await
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5), "{error}");
        assert!(
            matches!(error.receipt(), Some(receipt) if error.code() == "unsupported_input" && receipt.dispatch==DispatchState::NotSent),
            "{error}"
        );
        assert!(error.to_string().contains(hint), "{error}");
    }
    browser.close().await.unwrap();
}

// Content of a closed <details> and under content-visibility:hidden keeps its
// box though nothing draws it. content-visibility:auto below the fold is not
// drawn either, but is once scrolled to, so it stays visible and in reach.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn undrawn_content_is_hidden_unless_scrolling_draws_it() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML=`<details id=d><summary id=sum>More</summary><p id=closed>Text <b id=deep>deep</b></p><select id=pick><option value=a>A<option value=b>B</select></details><div id=box style='content-visibility:hidden;width:200px;height:50px'><p id=skipped>Skipped</p></div><div style='height:4000px'></div><section style='content-visibility:auto;contain-intrinsic-size:auto 500px'><div style='content-visibility:auto'><button id=auto onclick='this.textContent=&quot;done&quot;'>Go</button><input id=field></div></section><div style='height:4000px'></div>`")
        .discard()
        .await
        .unwrap();
    let visible = |selector: &'static str| {
        let page = &page;
        async move {
            let state = page.locator(selector).state().await.unwrap().unwrap();
            state.visible
        }
    };
    for selector in ["#closed", "#deep", "#skipped"] {
        assert!(!visible(selector).await, "{selector}");
        page.wait_until(Expectation::hidden(selector))
            .timeout(Duration::from_secs(5))
            .await
            .unwrap();
    }
    for selector in ["#d", "#sum", "#box", "#auto", "#field"] {
        assert!(visible(selector).await, "{selector}");
    }

    // What needs no pointer still works in there.
    page.locator("#pick").select(["b"]).await.unwrap();
    page.locator("#sum")
        .click()
        .expect(Expectation::visible("#deep"))
        .await
        .unwrap();

    page.locator("#auto")
        .click()
        .expect(Expectation::text("#auto", "done"))
        .await
        .unwrap();
    page.eval("scrollTo(0,0)").discard().await.unwrap();
    page.locator("#field").fill("ok").strict().await.unwrap();
    page.eval("scrollTo(0,0)").discard().await.unwrap();
    page.locator("#auto")
        .scroll_into_view()
        .strict()
        .await
        .unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; shared visibility fixture"]
async fn visibility_helpers_agree_with_rendering_and_preserve_transport_errors() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML=`<button id=hidden style='visibility:hidden'>Hidden</button><div style='visibility:hidden'><button id=inherited>Hidden parent</button></div><button id=none style='display:none'>None</button><div id=zero style='width:0;height:0'></div><button id=transparent style='opacity:0'>Transparent</button><button id=offscreen style='position:absolute;top:3000px'>Offscreen</button><button id=disabled disabled>Disabled</button>`").discard().await.unwrap();
    for selector in ["#hidden", "#inherited", "#none", "#zero"] {
        assert!(
            !page
                .locator(selector)
                .element()
                .await
                .unwrap()
                .is_visible()
                .await
                .unwrap(),
            "{selector}"
        );
        page.wait_until(eoka::Expectation::hidden(selector))
            .timeout(Duration::from_millis(500))
            .await
            .unwrap();
        assert!(
            matches!(
                page.wait_until(eoka::Expectation::visible(selector)).timeout(Duration::from_millis(100)).await,
                Err(error) if error.code() == eoka::ErrorCode::Timeout
            ),
            "{selector}"
        );
    }
    for selector in ["#transparent", "#offscreen", "#disabled"] {
        assert!(
            page.locator(selector)
                .element()
                .await
                .unwrap()
                .is_visible()
                .await
                .unwrap(),
            "{selector}"
        );
        page.wait_until(eoka::Expectation::visible(selector))
            .timeout(Duration::from_millis(500))
            .await
            .unwrap();
    }
    page.eval("setTimeout(()=>document.querySelector('#hidden').style.visibility='visible',100)")
        .discard()
        .await
        .unwrap();
    page.wait_until(eoka::Expectation::visible("#hidden"))
        .timeout(Duration::from_secs(2))
        .await
        .unwrap();
    let element = page.locator("#hidden").element().await.unwrap();
    assert!(element.is_visible().await.unwrap());
    browser.close().await.unwrap();
    assert!(element.is_visible().await.is_err());
}

#[tokio::test]
#[ignore = "requires Chrome; history fixture"]
async fn history_without_an_entry_fails_before_dispatch() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    for action in [Action::forward(), Action::History { delta: -5 }] {
        let error = page
            .act(action)
            .options(options())
            .strict()
            .await
            .unwrap_err();
        assert!(
            matches!(error.receipt(), Some(receipt) if error.code() == "history_unavailable"
                && receipt.dispatch == DispatchState::NotSent
                && receipt.outcome == ActionOutcome::NotDispatched),
            "{error:?}"
        );
    }

    // A real entry still navigates and verifies.
    page.goto("data:text/html,<p>second</p>").await.unwrap();
    let receipt = page
        .act(Action::back())
        .options(options())
        .strict()
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    assert_eq!(receipt.verification, Some(eoka::Evidence::DocumentReady));
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn find_by_text_returns_innermost_static_match() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML=`<div id=app><div id=wrap><span id=target>Sign in</span></div><p>Other</p></div>`").discard().await.unwrap();
    let found = page
        .locator(eoka::LocatorSpec::text("Sign in"))
        .element()
        .await
        .unwrap();
    assert_eq!(
        found.get_attribute("id").await.unwrap().as_deref(),
        Some("target")
    );
    // A strict text locator resolves without AmbiguousTarget: ancestors are
    // not matches.
    assert!(page
        .locator(LocatorSpec::text("Sign in"))
        .state()
        .await
        .unwrap()
        .is_some());
    // Quotes and template syntax are data, not code.
    page.eval(r"document.body.innerHTML=`<p id=q>it's \${x}</p>`")
        .discard()
        .await
        .unwrap();
    let quoted = page
        .locator(eoka::LocatorSpec::text("it's ${x}"))
        .element()
        .await
        .unwrap();
    assert_eq!(
        quoted.get_attribute("id").await.unwrap().as_deref(),
        Some("q")
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn fill_reports_a_masked_value_before_the_deadline() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML=`<input id=phone>`;document.querySelector('#phone').addEventListener('input',e=>{e.target.value=e.target.value.replace(/\\D/g,'')})").discard().await.unwrap();
    let started = std::time::Instant::now();
    let error = page
        .act(Action::Fill {
            target: LocatorSpec::css("#phone"),
            value: "12ab".into(),
            input_mode: Default::default(),
        })
        .options(ActionOptions::default().with_timeout(std::time::Duration::from_secs(20)))
        .strict()
        .await
        .unwrap_err();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "waited out the deadline"
    );
    assert_eq!(error.code(), "value_mismatch");
    let source = error.cause().expect("an action error");
    let text = source.to_string();
    assert!(
        !text.contains("12ab"),
        "value leaked into the error: {text}"
    );
    assert!(matches!(
        source.detail(),
        eoka::Detail::ValueMismatch {
            expected_chars: 4,
            actual_chars: 2,
            ..
        }
    ));
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn fill_accepts_a_reformatted_value_and_says_so() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let digits = "v.replace(/\\D/g,'')";
    let card = format!("{digits}.replace(/(.{{4}})(?=.)/g,'$1 ')");
    let phone = format!("{digits}.replace(/^(...)(...)(....)$/,'($1) $2-$3')");
    let amount = format!("{digits}.replace(/(.)(?=(...)+$)/g,'$1,')");
    let dollars = format!("'$'+{amount}");
    let country = format!("'+1 '+{digits}.replace(/^1/,'')");
    let upper = "v.toUpperCase()";
    // The field, how it rewrites its value, what is filled, and what it then
    // holds if that is the same value.
    let cases = [
        (
            "<input>",
            &*card,
            "4242424242424242",
            Some("4242 4242 4242 4242"),
        ),
        (
            "<input type=tel>",
            &phone,
            "5551234567",
            Some("(555) 123-4567"),
        ),
        ("<input>", &amount, "1500", Some("1,500")),
        ("<input>", &dollars, "1500", Some("$1,500")),
        ("<input>", &dollars, "-1500", None),
        ("<input>", &dollars, "1.5", None),
        ("<input>", "v+' %'", "45", Some("45 %")),
        ("<input type=password>", "v+'%'", "45", None),
        (
            "<input type=tel>",
            &country,
            "5551234567",
            Some("+1 5551234567"),
        ),
        (
            "<input autocomplete=\"shipping tel\">",
            &country,
            "5551234567",
            Some("+1 5551234567"),
        ),
        ("<input>", &country, "5551234567", None),
        ("<input>", upper, "Jane Doe", Some("JANE DOE")),
        ("<input>", digits, "555-123-4567", Some("5551234567")),
        ("<input maxlength=12>", &card, "4242424242424242", None),
        ("<input>", digits, "1.5", None),
        ("<input>", digits, "-1500", None),
        ("<input type=password>", upper, "Secret", None),
        (
            "<input autocomplete=current-password>",
            upper,
            "Secret",
            None,
        ),
        ("<textarea></textarea>", upper, "Jane", None),
        ("<div contenteditable></div>", upper, "Jane", None),
    ];
    for (html, rewrite, value, held) in cases {
        let setup = format!(
            "document.body.innerHTML = '{html}'; const f = document.body.firstChild; f.id = 'f';
             const key = f.isContentEditable ? 'textContent' : 'value';
             f.oninput = () => {{ const v = f[key]; const to = {rewrite}; if (to !== v) f[key] = to; }}"
        );
        page.eval(&format!("{{ {setup} }}"))
            .discard()
            .await
            .unwrap();
        let filled = page
            .act(Action::Fill {
                target: LocatorSpec::css("#f"),
                value: value.into(),
                input_mode: Some(eoka::InputMode::Bulk),
            })
            .await;
        if let Some(held) = held {
            let receipt = filled.unwrap();
            assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
            assert_eq!(receipt.verification, Some(eoka::Evidence::Value));
            assert_eq!(receipt.effect, Some(eoka::ClickEffect::ValueChange));
            assert_eq!(page.eval::<String>("f.value").await.unwrap(), held);
        } else {
            let error = filled.unwrap_err();
            assert_eq!(error.code(), "value_mismatch", "{html} {value}");
        }
    }
    // A value kept as requested is not called reformatted.
    page.eval("document.body.innerHTML = '<input id=f>'")
        .discard()
        .await
        .unwrap();
    let receipt = page.locator("#f").fill("Jane Doe").await.unwrap();
    assert_eq!(receipt.effect, None);
    browser.close().await.unwrap();
}

// The page formats what it got some time after the last key, or once more.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn fill_waits_for_a_page_that_formats_late() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    for (now, later, held) in [
        ("'...'", "'(555) 123-4567'", Some("(555) 123-4567")),
        ("'555-123-4567'", "'(555) 123-4567'", Some("(555) 123-4567")),
        ("'...'", "'(555) 123'", None),
    ] {
        page.eval(&format!(
            "{{ document.body.innerHTML = '<input id=f>'; let timer;
             f.oninput = () => {{ if (f.value.replace(/\\D/g, '').length < 10) return;
                f.value = {now}; clearTimeout(timer); timer = setTimeout(() => f.value = {later}, 400) }} }}"
        ))
        .discard()
        .await
        .unwrap();
        let filled = page.locator("#f").fill("5551234567").await;
        if let Some(held) = held {
            assert_eq!(
                filled.unwrap().effect,
                Some(eoka::ClickEffect::ValueChange),
                "{now}"
            );
            page.wait_until(Expectation::value("#f", held))
                .await
                .unwrap();
        } else {
            assert_eq!(filled.unwrap_err().code(), "value_mismatch");
        }
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn fill_with_nothing_empties_a_masked_field() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    // As Inputmask does: keys are handled, and any other edit is taken as
    // text to fit into the mask.
    let mask = "f.onkeydown = e => { if (e.key === 'Delete') { e.preventDefault(); f.value = '(___) ___-____' } };
                f.oninput = () => f.value = '(7__) ___-____'";
    let kept = "f.onkeydown = e => { if (e.key === 'Delete') e.preventDefault() }";
    for (html, setup, held) in [
        (
            "<input id=f value=\"(555) 123-4567\">",
            mask,
            Some("(___) ___-____"),
        ),
        (
            "<input id=f value=06/20/2026 placeholder=MM/DD/YYYY>",
            "f.oninput = () => f.value ||= f.placeholder",
            Some("MM/DD/YYYY"),
        ),
        (
            "<input id=f value=06/20/2026>",
            "f.oninput = () => f.value ||= 'MM/DD/YYYY'",
            None,
        ),
        // A field that only lets some keys through is emptied as before.
        ("<input id=f value=abc>", kept, Some("")),
        ("<textarea id=f>abc</textarea>", kept, Some("")),
        ("<input id=f type=number value=12>", "", Some("")),
        (
            "<input id=f type=password value=abc>",
            "f.oninput = () => f.value ||= '___'",
            None,
        ),
    ] {
        for mode in [eoka::InputMode::Bulk, eoka::InputMode::Sequential] {
            page.eval(&format!(
                "{{ document.body.innerHTML = '{html}'; const f = document.body.firstChild; {setup} }}"
            ))
            .discard()
            .await
            .unwrap();
            let filled = page
                .act(Action::Fill {
                    target: LocatorSpec::css("#f"),
                    value: String::new(),
                    input_mode: Some(mode),
                })
                .await;
            if let Some(held) = held {
                filled.unwrap();
                assert_eq!(page.eval::<String>("f.value").await.unwrap(), held);
            } else {
                assert_eq!(filled.unwrap_err().code(), "value_mismatch", "{html}");
            }
        }
    }
    browser.close().await.unwrap();
}

/// Six one-character boxes between two other fields. `advance` runs in the
/// box `b` (number `i` of `all`) after each character.
async fn code_boxes(page: &eoka::Page, attributes: &str, advance: &str) {
    page.eval(&format!(
        "{{ document.body.innerHTML = '<input id=before maxlength=1 {attributes}><div>' +
            '<span><input class=box style=\"width:40px\" {attributes}></span>'.repeat(6) +
            '</div><input id=other>';
         const all = [...document.querySelectorAll('.box')];
         all[0].id = 'first'; window.code = () => all.map(b => b.value || '-').join('') + '|' + before.value + other.value;
         all.forEach((b, i) => b.addEventListener('input', () => {{ {advance} }})) }}"
    ))
    .discard()
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_code_follows_the_focus_from_box_to_box() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let next = "if (b.value) all[i + 1]?.focus()";
    let late = "setTimeout(() => all[i + 1]?.focus(), 60)";
    let upper = "b.value = b.value.toUpperCase(); all[i + 1]?.focus()";
    let one = "maxlength=1";
    let human = Some(eoka::InputMode::Human);
    for (attributes, advance, mode, text, held) in [
        (one, next, None, "123456", "123456|"),
        ("maxlength=1 type=tel", next, human, "123456", "123456|"),
        ("", next, None, "123456", "123456|"),
        (one, late, None, "123456", "123456|"),
        (one, upper, None, "a1b2c3", "A1B2C3|"),
        (one, next, None, "1234", "1234--|"),
    ] {
        for fill in [true, false] {
            code_boxes(&page, attributes, advance).await;
            let target = LocatorSpec::css("#first");
            let action = if fill {
                Action::Fill {
                    target,
                    value: text.into(),
                    input_mode: mode,
                }
            } else {
                Action::Type {
                    target: Some(target),
                    text: text.into(),
                    input_mode: mode,
                }
            };
            let receipt = page.act(action).await.unwrap();
            assert_eq!(
                page.eval::<String>("code()").await.unwrap(),
                held,
                "{advance}"
            );
            if fill {
                assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
            }
        }
    }
    browser.close().await.unwrap();
}

// Regression: the second box was full, so the fill stopped after one character.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_code_replaces_the_one_that_the_boxes_hold() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    // Every code that the page would take, as many pages submit it.
    let taken = "if (all.every(b => b.value)) taken.push(all.map(b => b.value).join(''));";
    let next = "if (b.value) all[i + 1]?.focus()";
    let always = "all[i + 1]?.focus()";
    let one = "maxlength=1";
    for (attributes, advance, human, old, new, held) in [
        (one, next, false, "999999", "123456", "123456|"),
        (one, always, false, "999999", "123456", "123456|"),
        (
            "maxlength=1 onfocus=select()",
            next,
            false,
            "999999",
            "123456",
            "123456|",
        ),
        (
            "maxlength=1 type=tel",
            next,
            true,
            "999999",
            "123456",
            "123456|",
        ),
        // One left over from the old code, and a shorter new one.
        (one, next, false, "--9---", "123456", "123456|"),
        (one, next, false, "999999", "1234", "1234--|"),
    ] {
        let advance = format!("{taken} {advance}");
        code_boxes(&page, attributes, &advance).await;
        page.eval(&format!(
            "taken = []; document.querySelectorAll('.box').forEach((b, i) => b.value = '{old}'[i].replace('-', ''))"
        ))
        .discard()
        .await
        .unwrap();
        let fill = Action::Fill {
            target: LocatorSpec::css("#first"),
            value: new.into(),
            input_mode: human.then_some(eoka::InputMode::Human),
        };
        let receipt = page.act(fill).await.unwrap();
        assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
        let seen: (String, Vec<String>) = page.eval("[code(), taken]").await.unwrap();
        let whole = if new.len() == 6 {
            vec![new.into()]
        } else {
            vec![]
        };
        assert_eq!(seen, (held.into(), whole), "{attributes} {advance}");
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn typing_follows_the_focus_nowhere_else() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let next = "all[i + 1]?.focus()";
    let one = "maxlength=1";
    let stopped = "actionability_changed";
    for (attributes, advance, text, error, held) in [
        // Focus on an unrelated field, a box further on or one before.
        ("", "other.focus()", "123456", stopped, "1-----|"),
        (one, "other.focus()", "123456", stopped, "1-----|"),
        (one, "before.focus()", "123456", stopped, "1-----|"),
        (one, "all[i + 2].focus()", "123456", stopped, "1-----|"),
        (
            one,
            "i < 2 ? all[i + 1].focus() : other.focus()",
            "123456",
            stopped,
            "123---|",
        ),
        // A next box that holds something, takes nothing, or is no box.
        (
            one,
            "all[1].value = '9'; all[1].focus()",
            "123456",
            stopped,
            "19----|",
        ),
        (
            one,
            "all[1].readOnly = true; all[1].focus()",
            "123456",
            stopped,
            "1-----|",
        ),
        (
            one,
            "all[1].maxLength = 30; all[1].focus()",
            "123456",
            stopped,
            "1-----|",
        ),
        // More characters than boxes, or a page that refuses one.
        (one, next, "1234567", stopped, "123456|"),
        (
            one,
            "if (i === 1) b.value = ''; else all[i + 1]?.focus()",
            "123456",
            stopped,
            "1-----|",
        ),
        // Fields of two characters, and passwords.
        ("maxlength=2", next, "123456", stopped, "1-----|"),
        (
            "maxlength=1 type=password",
            next,
            "123456",
            stopped,
            "1-----|",
        ),
        // A page that moves the focus nowhere.
        (one, "", "12", "value_mismatch", "1-----|"),
        // A code that the page changes once it is complete.
        (
            one,
            "all[i + 1]?.focus(); if (i === 5) all[2].value = '0'",
            "123456",
            "value_mismatch",
            "120456|",
        ),
    ] {
        code_boxes(&page, attributes, advance).await;
        let filled = page.locator("#first").fill(text).await;
        let held_now: String = page.eval("code()").await.unwrap();
        assert_eq!(held_now, held, "{attributes} {advance}");
        assert_eq!(filled.unwrap_err().code(), error, "{attributes} {advance}");
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn goto_to_an_attachment_fails_fast_as_aborted() {
    let fixture = support::HttpFixture::start(|_| async {
        support::Response {
            status: "200 OK",
            headers: vec![
                ("Content-Type".into(), "application/octet-stream".into()),
                (
                    "Content-Disposition".into(),
                    "attachment; filename=x.bin".into(),
                ),
            ],
            body: vec![0; 16],
            body_gate: None,
        }
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let started = std::time::Instant::now();
    let error = page.goto(&fixture.url).await.unwrap_err();
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert!(
        error.receipt().is_some() && error.code() == "navigation_aborted",
        "{error:?}"
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn expectation_survives_a_navigation_started_by_the_click() {
    let fixture = support::HttpFixture::start(|request| async move {
        if request.target.starts_with("/next") {
            support::Response::html("<h1 id=done>Next page</h1>")
        } else {
            support::Response::html("<a id=go href=/next>Go</a>")
        }
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let receipt = page
        .act(Action::Click {
            target: LocatorSpec::css("#go"),
            pace: Some(eoka::Pace::Native),
            count: eoka::ClickCount::Single,
        })
        .options(
            ActionOptions::default()
                .with_expect(Some(Expectation::Visible {
                    target: LocatorSpec::css("#done"),
                }))
                .with_destination(eoka::Destination::Current)
                .with_timeout(std::time::Duration::from_secs(10)),
        )
        .strict()
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    // A path names the page on whatever host it is.
    let page = browser.new_page(&fixture.url).await.unwrap();
    page.eval("document.querySelector('#go').href = '/next?tab=1#top'")
        .discard()
        .await
        .unwrap();
    let receipt = page
        .locator("#go")
        .click()
        .expect(Expectation::url("/next?tab=1"))
        .await
        .unwrap();
    assert_eq!(receipt.verification, Some(eoka::Evidence::Url));
    page.wait_until(Expectation::url("/next?tab=1#top"))
        .await
        .unwrap();
    let error = page
        .wait_until(Expectation::url("/next"))
        .timeout(Duration::from_millis(300))
        .await
        .unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::Timeout);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn with_retry_stops_on_permanent_errors() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let calls = std::sync::atomic::AtomicU32::new(0);
    let error = eoka::with_retry(5, Duration::from_millis(1), || async {
        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        eoka::BrowserSession::new(Vec::new(), String::new(), String::new())
            .cookies_for_url("not a url")
            .map(drop)
    })
    .await
    .unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::InvalidUrl);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    let calls = std::sync::atomic::AtomicU32::new(0);
    let error = eoka::with_retry(3, Duration::from_millis(1), || async {
        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        page.eval::<()>("throw new Error('slow')").await
    })
    .await
    .unwrap_err();
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert!(
        matches!(error.detail(), eoka::Detail::RetryExhausted { attempts: 3, last } if last.code() == eoka::ErrorCode::JavaScript)
    );

    let result: String = eoka::with_retry(3, Duration::from_millis(1), || async {
        page.eval(
            "window.__attempts = (window.__attempts || 0) + 1; \
             if (window.__attempts < 3) throw new Error('not yet'); 'done'",
        )
        .await
    })
    .await
    .unwrap();
    assert_eq!(result, "done");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn locator_covers_hover_focus_type_and_submit() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML=`<form id=f onsubmit='event.preventDefault();document.querySelector(\"#h\").textContent=\"sent\"'><input id=q></form><div id=h>hover</div>`").discard().await.unwrap();
    let receipt = page
        .locator("#h")
        .hover()
        .options(options())
        .strict()
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    let receipt = page
        .locator("#q")
        .focus()
        .options(options())
        .strict()
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    page.locator("#q")
        .type_text("abc")
        .options(options().with_expect(Some(Expectation::Value {
            target: LocatorSpec::css("#q"),
            value: "abc".into(),
        })))
        .strict()
        .await
        .unwrap();
    page.locator("#q")
        .submit()
        .options(options().with_expect(Some(Expectation::Text {
            target: LocatorSpec::css("#h"),
            value: "sent".into(),
            matching: eoka::TextMatch::Exact,
        })))
        .strict()
        .await
        .unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn finders_waits_and_element_reads_ignore_a_sabotaged_page_world() {
    use serde_json::{json, Value};
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let main_world = |expression: &str| {
        let session = page.session().clone();
        let params = json!({"expression": expression, "returnByValue": true});
        async move {
            let reply: Value = session.send("Runtime.evaluate", &params).await.unwrap();
            assert!(reply.get("exceptionDetails").is_none(), "{reply}");
            reply["result"]["value"].clone()
        }
    };
    main_world("document.body.innerHTML=`<div><p class=item id=first>one</p><p class=item id=second>two</p></div><span id=label>Sign in</span><button id=btn>Sign in</button><input id=field value=real><div id=late style='display:none'>late</div>`").await;
    // Every DOM, Array and accessor eoka's finders and Element reads use now
    // lies and counts its calls; none of them may be reached.
    main_world(r"window.calls=0;const hit=()=>{window.calls++};
        for(const proto of [Document.prototype,Element.prototype,DocumentFragment.prototype]){proto.querySelectorAll=function(){hit();return []};proto.querySelector=function(){hit();return null}}
        for(const name of ['filter','map','some','includes','concat','find','forEach']){Array.prototype[name]=function(){hit();return []}}
        Array.from=function(){hit();return []};
        const getter=(proto,name,value)=>Object.defineProperty(proto,name,{get(){hit();return value},configurable:true});
        getter(HTMLInputElement.prototype,'value','hacked');
        getter(Node.prototype,'textContent','hacked');
        getter(HTMLElement.prototype,'innerText','hacked');
        Element.prototype.getAttribute=function(){hit();return 'hacked'};
        Element.prototype.getBoundingClientRect=function(){hit();return new DOMRect(0,0,0,0)};
        window.getComputedStyle=function(){hit();return {visibility:'hidden',getPropertyValue(){return 'hacked'}}};
        setTimeout(()=>{document.getElementById('late').style.display='block'},200);").await;

    // find is first-match where a strict locator is ambiguous.
    let first = page.locator("p.item").element().await.unwrap();
    assert_eq!(
        first.get_attribute("id").await.unwrap().as_deref(),
        Some("first")
    );
    assert_eq!(first.text().await.unwrap(), "one");
    assert!(first.is_visible().await.unwrap());
    let ambiguous = page.locator("p.item").state().await.unwrap_err();
    assert_eq!(ambiguous.code(), eoka::ErrorCode::AmbiguousTarget);
    let count = page.locator("p.item").count().await.unwrap();
    assert_eq!(
        ambiguous.message(),
        format!("css:p.item matched {count} elements; pick one with .first() or .nth(i)")
    );

    let all = page.locator("p.item").all().await.unwrap();
    let mut ids = Vec::new();
    for element in &all {
        ids.push(
            element
                .get_attribute("id")
                .await
                .unwrap()
                .unwrap_or_default(),
        );
    }
    assert_eq!(ids, ["first", "second"]);
    assert!(page.locator("p.none").all().await.unwrap().is_empty());
    assert!(page.locator("#field").exists().await.unwrap());
    assert!(!page.locator("#missing").exists().await.unwrap());

    // Interactive elements win over static ones.
    let sign_in = page
        .locator(eoka::LocatorSpec::text("Sign in"))
        .element()
        .await
        .unwrap();
    assert_eq!(sign_in.tag_name().await.unwrap(), "button");
    assert_eq!(
        sign_in.get_attribute("id").await.unwrap().as_deref(),
        Some("btn")
    );

    let field = page.locator("#field").element().await.unwrap();
    assert_eq!(field.value().await.unwrap(), "real");
    assert!(field.is_enabled().await.unwrap());
    assert_eq!(field.css("display").await.unwrap(), "inline-block");

    page.wait_until(eoka::Expectation::visible("#late"))
        .timeout(Duration::from_secs(5))
        .await
        .unwrap();
    let late = page.locator("#late").element().await.unwrap();
    assert_eq!(late.text().await.unwrap(), "late");
    assert_eq!(main_world("window.calls").await, json!(0));

    // A removed element can still be read; actions on it are stale.
    main_world("document.getElementById('second').remove()").await;
    let removed = &all[1];
    assert_eq!(removed.text().await.unwrap(), "two");
    assert_eq!(
        removed.get_attribute("id").await.unwrap().as_deref(),
        Some("second")
    );
    // Visibility is an action-style check: a detached node is stale, not
    // hidden, and is never retargeted.
    assert_eq!(
        removed.is_visible().await.unwrap_err().code(),
        eoka::ErrorCode::TargetStale
    );

    // An invalid selector is an argument error, not a raw CDP failure.
    let Err(invalid) = page.locator("p[").element().await else {
        panic!("an invalid selector must fail");
    };
    assert_eq!(invalid.code(), eoka::ErrorCode::InvalidArgument);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn locators_run_outside_the_page_world() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    // A page that watches or sabotages the DOM APIs locators use.
    page.eval("document.body.innerHTML='<button id=go onclick=\"this.textContent=\\'done\\'\">Go</button>';window.calls=0;for(const name of ['querySelectorAll','elementFromPoint']){const original=Document.prototype[name];Document.prototype[name]=function(...args){window.calls++;return name==='querySelectorAll'?[]:original.apply(this,args)}}").discard().await.unwrap();
    let receipt = page
        .locator("#go")
        .click()
        .options(options().with_expect(Some(Expectation::Text {
            target: LocatorSpec::css("#go"),
            value: "done".into(),
            matching: eoka::TextMatch::Exact,
        })))
        .strict()
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    assert_eq!(page.eval::<u32>("window.calls").await.unwrap(), 0);
    // After a navigation the cached world is gone; the next locator recovers.
    page.act(eoka::Action::reload()).await.unwrap();
    page.eval("document.body.innerHTML='<p id=again>x</p>'")
        .discard()
        .await
        .unwrap();
    assert!(page.locator("#again").state().await.unwrap().is_some());
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; closed shadow root fixture"]
async fn pinned_nodes_inside_closed_shadow_roots_receive_pointer_input() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("window.hits=0;const outer=document.body.appendChild(document.createElement('div')).attachShadow({mode:'closed'});outer.innerHTML='<p>outer</p><div id=inner></div>';const inner=outer.querySelector('#inner').attachShadow({mode:'closed'});inner.innerHTML='<button>Deep</button>';inner.querySelector('button').onclick=()=>window.hits++").discard().await.unwrap();
    let tree: serde_json::Value = page
        .session()
        .send("Accessibility.getFullAXTree", &serde_json::json!({}))
        .await
        .unwrap();
    let id = tree["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["role"]["value"] == "button" && node["name"]["value"] == "Deep")
        .and_then(|node| node["backendDOMNodeId"].as_i64())
        .unwrap();
    let pinned = LocatorSpec::new(eoka::LocatorQuery::BackendNode { id: id.into() });
    for pace in [eoka::Pace::Native, eoka::Pace::Human] {
        page.act(Action::Click {
            target: pinned.clone(),
            pace: Some(pace),
            count: eoka::ClickCount::Single,
        })
        .options(options())
        .await
        .unwrap();
    }
    assert_eq!(page.eval::<u32>("window.hits").await.unwrap(), 2);
    page.eval("document.body.insertAdjacentHTML('beforeend',`<div style='position:fixed;inset:0;background:white;z-index:9999'></div>`)").discard().await.unwrap();
    let error = page
        .act(Action::Click {
            target: pinned,
            pace: Some(eoka::Pace::Native),
            count: eoka::ClickCount::Single,
        })
        .options(options().with_timeout(std::time::Duration::from_millis(200)))
        .await
        .unwrap_err();
    assert!(
        matches!(error.receipt(), Some(receipt) if receipt.outcome == ActionOutcome::NotDispatched)
    );
    assert_eq!(page.eval::<u32>("window.hits").await.unwrap(), 2);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; failed login fixture"]
async fn a_verification_timeout_names_what_was_seen_and_selectors_take_one_line_locators() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval(
        "document.body.innerHTML='<button id=login onclick=\"document.getElementById(`flash`).textContent=`Invalid credentials`\">Log in</button><p id=flash></p>'",
    )
    .discard()
    .await
    .unwrap();
    let error = page
        .act(Action::Click {
            target: LocatorSpec::css("#login"),
            pace: Some(eoka::Pace::Native),
            count: eoka::ClickCount::Single,
        })
        .options(
            ActionOptions::expecting(Expectation::Text {
                target: LocatorSpec::css("#flash"),
                value: "secure area".into(),
                matching: eoka::TextMatch::Contains,
            })
            .with_timeout(std::time::Duration::from_millis(1500)),
        )
        .strict()
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("last seen: css:#flash text was \"Invalid credentials\""),
        "{error}"
    );
    let waited = page
        .wait_until(Expectation::url_contains("/secure"))
        .timeout(Duration::from_millis(200))
        .await
        .unwrap_err();
    assert!(
        waited.to_string().contains("last seen: the URL was"),
        "{waited}"
    );
    page.eval("document.getElementById('flash').textContent=''")
        .discard()
        .await
        .unwrap();
    page.locator("text:Log in")
        .click()
        .expect(Expectation::Text {
            target: LocatorSpec::css("#flash"),
            value: "Invalid".into(),
            matching: eoka::TextMatch::Contains,
        })
        .await
        .unwrap();
    let invalid = page.locator("a[[").click().await.unwrap_err();
    let text = invalid.to_string();
    assert!(text.contains("invalid CSS selector \"a[[\""), "{text}");
    assert!(
        !text.contains("invalid_argument: invalid_argument"),
        "{text}"
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; closed shadow root form"]
async fn fill_and_focus_reach_controls_inside_closed_shadow_roots() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("const outer=document.body.appendChild(document.createElement('div')).attachShadow({mode:'closed'});outer.innerHTML='<div id=inner></div>';outer.querySelector('#inner').attachShadow({mode:'closed'}).innerHTML='<input id=deep>'").discard().await.unwrap();
    // Focus is retargeted at each closed host; the per-character focus check
    // used to see only the host and stopped typing until the deadline.
    let receipt = page
        .locator("#deep")
        .fill("inside")
        // Room for a stealth page's human typing.
        .options(options().with_timeout(Duration::from_secs(10)))
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    assert_eq!(
        page.locator("#deep")
            .element()
            .await
            .unwrap()
            .value()
            .await
            .unwrap(),
        "inside"
    );
    page.wait_until(Expectation::focused("#deep"))
        .timeout(Duration::from_secs(2))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; textarea fixture"]
async fn fill_and_type_insert_one_line_break_for_crlf() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<textarea id=t></textarea>'")
        .discard()
        .await
        .unwrap();
    let receipt = page
        .locator("#t")
        .fill("one\r\ntwo\rthree")
        // Room for a stealth page's human typing.
        .options(options().with_timeout(Duration::from_secs(10)))
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    page.locator("#t").type_text("\r\nfour").await.unwrap();
    assert_eq!(
        page.locator("#t")
            .element()
            .await
            .unwrap()
            .value()
            .await
            .unwrap(),
        "one\ntwo\nthree\nfour"
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; hash routing fixture"]
async fn the_url_and_url_expectations_include_the_fragment() {
    let server = support::HttpFixture::html(
        "<button id=route onclick=\"history.pushState({}, '', '#/dashboard')\">Dashboard</button>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let receipt = page
        .locator("#route")
        .click()
        .expect(Expectation::url_contains("#/dashboard"))
        .timeout(Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    assert_eq!(
        page.url().await.unwrap(),
        format!("{}#/dashboard", server.url)
    );
    page.wait_until(Expectation::url(format!("{}#/dashboard", server.url)))
        .timeout(Duration::from_secs(2))
        .await
        .unwrap();
    let frames = page.frames().await.unwrap();
    assert_eq!(frames[0].info.url, format!("{}#/dashboard", server.url));
    page.goto(format!("{}#top", server.url)).await.unwrap();
    assert_eq!(page.url().await.unwrap(), format!("{}#top", server.url));
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; whitespace fixture"]
async fn text_locators_and_expectations_read_whitespace_runs_as_one_space() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval(
        "document.body.innerHTML='<button id=a>Sign&nbsp;In</button><p id=b>Saved<br>just now</p>'",
    )
    .discard()
    .await
    .unwrap();
    assert_eq!(
        page.locator("text:Sign In")
            .element()
            .await
            .unwrap()
            .tag_name()
            .await
            .unwrap(),
        "button"
    );
    assert_eq!(
        page.locator("text:saved just")
            .element()
            .await
            .unwrap()
            .tag_name()
            .await
            .unwrap(),
        "p"
    );
    for expectation in [
        Expectation::text("#a", "Sign In"),
        Expectation::text("#b", "Saved just now"),
        Expectation::text_contains("#b", "Saved just"),
    ] {
        page.wait_until(expectation)
            .timeout(Duration::from_secs(2))
            .await
            .unwrap();
    }
    let error = page
        .wait_until(Expectation::text("#b", "Saved"))
        .timeout(Duration::from_millis(200))
        .await
        .unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::Timeout);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; download fixture"]
async fn download_started_is_proven_without_a_download_watch() {
    let server = support::HttpFixture::start(|request| async move {
        if request.target == "/report" {
            let mut response = support::Response::html("contents");
            response.headers.push((
                "Content-Disposition".into(),
                "attachment; filename=f.txt".into(),
            ));
            response
        } else {
            support::Response::html("<a id=dl href=/report>Download</a>")
        }
    })
    .await;
    let browser = support::browser().await;
    // Downloads allowed into a temporary directory with download events
    // off (what a stopped `DownloadWatch` leaves, apart from the directory):
    // Chrome then sends no `Browser.downloadWillBegin`.
    let directory = std::env::temp_dir().join(format!("eoka-download-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    browser
        .execute(&SetDownloadBehavior {
            behavior: "allowAndName",
            download_path: directory.to_str().unwrap(),
            events_enabled: false,
        })
        .await
        .unwrap();
    let page = browser.new_page(&server.url).await.unwrap();
    let clicked = page
        .locator("#dl")
        .click()
        .expect(Expectation::DownloadStarted)
        .timeout(Duration::from_secs(20))
        .await
        .unwrap();
    assert_eq!(clicked.outcome, ActionOutcome::VerifiedComplete);
    let navigated = page
        .goto(format!("{}report", server.url))
        .expect(Expectation::DownloadStarted)
        .timeout(Duration::from_secs(20))
        .await
        .unwrap();
    assert!(clicked.download_guid.is_some());
    assert!(navigated.download_guid.is_some());
    browser.close().await.unwrap();
    let _ = std::fs::remove_dir_all(&directory);
}

/// A page whose buttons and links start downloads outside its own frame.
async fn download_page() -> support::HttpFixture {
    support::HttpFixture::start(|request| async move {
        if request.target.starts_with("/file") {
            let mut response = support::Response::html("contents");
            response
                .headers
                .push(("Content-Disposition".into(), "attachment".into()));
            response
        } else {
            support::Response::html(
                "<button id=frame onclick=\"load('/file-frame')\">frame</button>
                 <a id=tab target=_blank href=/file-tab>tab</a>
                 <button id=nothing>nothing</button>
                 <script>
                 function load(url) {
                   const frame = document.createElement('iframe');
                   frame.hidden = true;
                   frame.src = url;
                   document.body.append(frame);
                 }
                 </script>",
            )
        }
    })
    .await
}

#[tokio::test]
#[ignore = "requires Chrome; download fixture"]
async fn a_download_from_a_frame_or_tab_the_click_opens_is_its_own() {
    let server = download_page().await;
    let browser = support::browser().await;
    let staging = support::Directory::new();
    let mut downloads = browser.watch_downloads(&staging.0).await.unwrap();
    let page = browser.new_page(&server.url).await.unwrap();
    for (button, file) in [("#frame", "/file-frame"), ("#tab", "/file-tab")] {
        let receipt = page
            .locator(button)
            .click()
            .expect(Expectation::DownloadStarted)
            .timeout(Duration::from_secs(20))
            .await
            .unwrap();
        let begun = next_download(&mut downloads).await;
        assert!(begun.url.ends_with(file), "{}", begun.url);
        assert_eq!(receipt.download_guid, Some(begun.guid));
    }
    downloads.stop().await.unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; download fixture"]
async fn a_download_from_another_tab_is_not_the_clicks() {
    let server = download_page().await;
    let browser = support::browser().await;
    let staging = support::Directory::new();
    let mut downloads = browser.watch_downloads(&staging.0).await.unwrap();
    let page = browser.new_page(&server.url).await.unwrap();
    let other = browser.new_page(&server.url).await.unwrap();
    // A frame of the other tab and a tab that it opens download meanwhile.
    page.eval("nothing.onclick = () => { window.clicked = true }")
        .discard()
        .await
        .unwrap();
    let click = tokio::spawn({
        let page = page.clone();
        async move {
            page.locator("#nothing")
                .click()
                .expect(Expectation::DownloadStarted)
                .timeout(Duration::from_secs(8))
                .await
        }
    });
    page.wait_until(Expectation::visible("#nothing"))
        .await
        .unwrap();
    while !page.eval::<bool>("window.clicked === true").await.unwrap() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    other.eval("load('/file-frame')").discard().await.unwrap();
    next_download(&mut downloads).await;
    other.locator("#tab").click().await.unwrap();
    next_download(&mut downloads).await;
    let error = click.await.unwrap().unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::ActionTimeout, "{error}");
    downloads.stop().await.unwrap();
    browser.close().await.unwrap();
}

async fn next_download(downloads: &mut eoka::DownloadWatch) -> eoka::DownloadBeginning {
    loop {
        let event = downloads.next_event_timeout(Duration::from_secs(20)).await;
        if let eoka::DownloadEvent::Beginning(begun) = event.unwrap().expect("a download") {
            return begun;
        }
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SetDownloadBehavior<'a> {
    behavior: &'a str,
    download_path: &'a str,
    events_enabled: bool,
}

impl eoka::cdp::Command for SetDownloadBehavior<'_> {
    const METHOD: &'static str = "Browser.setDownloadBehavior";
    type Response = serde_json::Value;
}

#[tokio::test]
#[ignore = "requires Chrome; keyboard and wheel fixture"]
async fn fills_press_keys_and_human_fills_click_and_wheel_into_view() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.style.height='6000px';document.body.innerHTML=`<input id=near><input id=far value=old style='position:absolute;top:3000px;left:100px'>`;window.seen=[];['keydown','keyup','wheel','mousedown'].forEach(t=>addEventListener(t,e=>seen.push({t,key:e.key,x:e.clientX,y:e.clientY}),true))").discard().await.unwrap();

    // Sequential (the default) presses a key per character.
    page.locator("#near").fill("ab").await.unwrap();
    let keys: Vec<String> = page
        .eval("seen.filter(e=>e.t==='keydown').map(e=>e.key)")
        .await
        .unwrap();
    assert_eq!(keys, ["a", "b"]);

    // Human scrolls with the wheel, clicks the field, selects the old text
    // from the keyboard and types over it.
    page.eval::<()>("seen=[]").discard().await.unwrap();
    page.locator("#far")
        .fill("new")
        .human()
        .timeout(Duration::from_secs(30))
        .await
        .unwrap();
    assert_eq!(page.eval::<String>("far.value").await.unwrap(), "new");
    let summary: serde_json::Value = page
        .eval("({wheels:seen.filter(e=>e.t==='wheel').length,keys:seen.filter(e=>e.t==='keydown').map(e=>e.key),presses:seen.filter(e=>e.t==='mousedown').map(e=>[e.x,e.y])})")
        .await
        .unwrap();
    assert!(summary["wheels"].as_u64().unwrap() > 0, "{summary}");
    let modifier = if cfg!(target_os = "macos") {
        "Meta"
    } else {
        "Control"
    };
    assert_eq!(
        summary["keys"],
        serde_json::json!([modifier, "a", "n", "e", "w"])
    );
    let press = &summary["presses"][0];
    for coordinate in [&press[0], &press[1]] {
        let value = coordinate.as_f64().unwrap();
        assert!((value - value.round()).abs() < f64::EPSILON, "{summary}");
    }
}

#[tokio::test]
#[ignore = "requires Chrome; evaluation results"]
async fn evaluation_results_follow_json_and_name_what_json_cannot_hold() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    assert!(page
        .eval::<serde_json::Value>("undefined")
        .json(1024)
        .await
        .is_err());
    // Lenient values JSON cannot hold fail as serialization, naming the value.
    for (source, named) in [
        ("NaN", "NaN"),
        ("1/0", "Infinity"),
        ("10n", "10n"),
        ("undefined", "undefined"),
    ] {
        let error = page.eval::<serde_json::Value>(source).await.unwrap_err();
        assert_eq!(
            error.code(),
            eoka::ErrorCode::Serialization,
            "{source}: {error}"
        );
        assert!(error.to_string().contains(named), "{source}: {error}");
    }
    assert_eq!(page.eval::<f64>("-0").await.unwrap(), 0.0);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; ARIA state fixture"]
async fn element_reads_agree_with_expectations_on_aria_states_and_editors() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval(
        r#"document.body.innerHTML = `
            <div role=checkbox id=box aria-checked=false tabindex=0
                 onclick="this.setAttribute('aria-checked', this.getAttribute('aria-checked') !== 'true')">Remember me</div>
            <fieldset disabled><button id=inside>Inside</button></fieldset>
            <div role=button id=aria aria-disabled=true>Busy</div>`"#,
    )
    .discard()
    .await
    .unwrap();
    let receipt = page
        .locator("#box")
        .click()
        .expect(Expectation::checked("#box", true))
        .timeout(Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    assert!(page
        .locator("#box")
        .element()
        .await
        .unwrap()
        .is_checked()
        .await
        .unwrap());
    page.eval(
        "document.body.insertAdjacentHTML('beforeend', '<div id=editor contenteditable></div>')",
    )
    .discard()
    .await
    .unwrap();
    page.locator("#editor").fill("typed").await.unwrap();
    let editor = page.locator("#editor").element().await.unwrap();
    assert_eq!(editor.value().await.unwrap(), "typed");
    for id in ["#inside", "#aria"] {
        let element = page.locator(id).element().await.unwrap();
        assert!(!element.is_enabled().await.unwrap(), "{id}");
    }
}

/// A page whose field `#t` moves down the first time the pointer reaches it,
/// leaving a button in its place. `document.title` counts the presses that
/// landed on anything but the field.
const SHIFTING: &str = "<!doctype html><body style='margin:0'><div style='height:150px'></div>
    <input id=t style='display:block;box-sizing:border-box;width:300px;height:40px'><script>
    let wrong = 0;
    const count = () => { document.title = document.body.dataset.wrong = wrong; };
    count();
    addEventListener('mousedown', (e) => { if (e.target !== t) wrong++; count(); }, true);
    t.addEventListener('mousemove', () => {
        const buy = document.createElement('button');
        buy.textContent = 'Buy now';
        buy.style.cssText = 'display:block;width:100%;height:60px';
        t.before(buy);
    }, { once: true });
    </script>";

#[tokio::test]
#[ignore = "requires Chrome; layout shift fixture"]
async fn human_fills_never_press_what_moved_into_the_fields_place() {
    let field = support::HttpFixture::html(SHIFTING).await;
    let framed = format!(
        "<!doctype html><body style='margin:0'><iframe id=f style='border:0;width:600px;height:400px' src='http://localhost:{}/'></iframe>",
        field.port()
    );
    let top = support::HttpFixture::start(move |_| {
        let framed = framed.clone();
        async move { support::Response::html(&framed) }
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let wait = Duration::from_secs(30);

    page.goto(&field.url).await.unwrap();
    page.locator("#t")
        .fill("ab")
        .human()
        .timeout(wait)
        .await
        .unwrap();
    assert_eq!(page.eval::<String>("t.value").await.unwrap(), "ab");
    assert_eq!(page.title().await.unwrap(), "0");

    // A handle's action never starts over, so it follows the field itself.
    page.goto(&field.url).await.unwrap();
    let handle = page.locator("#t").element().await.unwrap();
    handle.type_text("ab").human().timeout(wait).await.unwrap();
    assert_eq!(handle.value().await.unwrap(), "ab");
    assert_eq!(page.title().await.unwrap(), "0");

    page.goto(&top.url).await.unwrap();
    page.locator("#t")
        .fill("ab")
        .human()
        .timeout(wait)
        .await
        .unwrap();
    let wrong: String = page
        .eval("document.body.dataset.wrong")
        .frame(eoka::Frame::element("#f"))
        .await
        .unwrap();
    assert_eq!(wrong, "0");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; moving target fixture"]
async fn human_input_follows_a_target_that_moves_and_fills_one_that_never_stops() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let wait = Duration::from_secs(30);

    // Moves while the pointer is on its way, as an element that slides in does.
    page.mouse().move_to(900.0, 500.0).await.unwrap();
    page.eval(
        "document.body.innerHTML = `<div id=menu style='position:absolute;left:50px;top:100px;width:120px;height:40px'>Menu</div>`;
         document.addEventListener('mousemove', () => { menu.style.left = '500px'; }, { once: true });",
    )
    .discard()
    .await
    .unwrap();
    let hovered = page
        .locator("#menu")
        .hover()
        .human()
        .timeout(wait)
        .await
        .unwrap();
    assert_eq!(hovered.outcome, ActionOutcome::VerifiedComplete);

    // Jumps away whenever the pointer reaches it: no press can be aimed at it.
    page.eval(
        "document.body.innerHTML = `<input id=t style='position:absolute;left:50px;top:100px;width:120px;height:40px'>`;
         window.presses = 0;
         addEventListener('mousedown', () => presses++, true);
         t.addEventListener('mousemove', () => { t.style.left = t.style.left === '50px' ? '500px' : '50px'; });",
    )
    .discard()
    .await
    .unwrap();
    page.locator("#t")
        .fill("ab")
        .human()
        .timeout(wait)
        .await
        .unwrap();
    let after: (String, u32) = page.eval("[t.value, presses]").await.unwrap();
    assert_eq!(after, ("ab".to_owned(), 0));
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; document.open fixture"]
async fn a_document_left_open_counts_as_ready_once_it_waits_for_nothing() {
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let held = gate.clone();
    let server = support::HttpFixture::start(move |request| {
        let held = held.clone();
        async move {
            match request.target.as_str() {
                "/slow.js" => {
                    let mut response =
                        support::Response::html("document.write('<h1 id=t>written</h1>')");
                    response.headers = vec![("Content-Type".into(), "text/javascript".into())];
                    response.body_gate = Some(held);
                    response
                }
                "/script" => support::Response::html(
                    "<script>onload = () => {
                       document.open();
                       document.write('<script src=/slow.js></scr' + 'ipt><p id=after>after</p>');
                     }</script>",
                ),
                _ => support::Response::html(
                    "<script>onload = () => {
                       document.open();
                       document.write('<h1 id=t>written</h1>');
                     }</script>",
                ),
            }
        }
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.goto(&server.url)
        .timeout(Duration::from_secs(20))
        .await
        .unwrap();
    page.wait_until(Expectation::text("#t", "written"))
        .timeout(Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(
        page.eval::<String>("document.readyState").await.unwrap(),
        "loading"
    );
    page.wait_until(Expectation::DocumentReady)
        .timeout(Duration::from_secs(10))
        .await
        .unwrap();

    // The parser stands still until the script arrives.
    let goto = tokio::spawn({
        let (page, url) = (page.clone(), format!("{}script", server.url));
        async move { page.goto(url).timeout(Duration::from_secs(20)).await }
    });
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let early = goto.is_finished();
    gate.add_permits(1);
    goto.await.unwrap().unwrap();
    assert!(!early, "the document was still waiting for its script");
    page.wait_until(Expectation::text("#after", "after"))
        .timeout(Duration::from_secs(10))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

/// Two levels of a menu that CSS alone opens: a submenu closes as soon as the
/// pointer is over the next item. Counts the times it was over another one.
const HOVER_MENU: &str = "<!doctype html><style>
    body{margin:20px}ul{display:none;position:absolute;margin:0;padding:0;list-style:none;width:150px;background:#eee}
    li{position:relative;height:30px;padding:0 8px;box-sizing:border-box}
    #menu{position:relative;width:120px;height:30px}#menu>ul{left:0;top:100%}li>ul{left:100%;top:0}
    #menu:hover>ul,li:hover>ul{display:block}</style>
    <div id=menu>Menu<ul id=items></ul></div><p id=picked></p><script>
    window.others=0;
    for(const item of ['one','two','three','four','five','six']){
        const li=document.createElement('li');li.id=item;li.append(item);
        const ul=document.createElement('ul');
        for(let i=1;i<6;i++){const entry=document.createElement('li');entry.id=item+i;entry.append(item+' '+i);ul.append(entry)}
        li.append(ul);items.append(li);
        li.onmouseenter=()=>{if(item!=='one')others++};
    }
    menu.onclick=e=>{picked.textContent=e.target.id};</script>";

// Regression: the curved path of a click cut across the items under the open
// one, whose submenu closed, and the click waited for its target until the
// deadline.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_click_steers_to_a_submenu_entry_without_leaving_the_menu() {
    let server = support::HttpFixture::start(|request| async move {
        support::Response::html(match request.target.as_str() {
            "/menu" => HOVER_MENU,
            "/framed" => {
                "<!doctype html><p>above</p><iframe src='/menu' style='margin:30px;width:500px;height:400px'></iframe>"
            }
            _ => "",
        })
    })
    .await;
    let browser = support::browser().await;
    for path in ["menu", "framed"] {
        let page = browser.new_blank_page().await.unwrap();
        for _ in 0..3 {
            page.goto(format!("{}{path}", server.url)).await.unwrap();
            page.locator("#menu").hover().await.unwrap();
            page.locator("#one").hover().await.unwrap();
            let window = if path == "menu" {
                "window"
            } else {
                "frames[0]"
            };
            page.eval(&format!("{window}.others=0"))
                .discard()
                .await
                .unwrap();
            page.locator("#one5")
                .click()
                .expect(Expectation::text("#picked", "one5"))
                .await
                .unwrap();
            let others: u32 = page.eval(&format!("{window}.others")).await.unwrap();
            assert_eq!(others, 0, "{path}: the pointer was over another item");
        }
    }
    browser.close().await.unwrap();
}

// Chrome reports such a URL escaped, and the server gets it that way.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_expected_url_may_be_written_in_any_script() {
    let targets = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = targets.clone();
    let server = support::HttpFixture::start(move |request| {
        seen.lock().unwrap().push(request.target);
        async {
            support::Response::html(
                "<meta charset=utf-8><a href='/日本/東京?q=a b&amp;r=Zürich#über'>x</a>\
                 <button onclick='history.pushState(0, 0, \"/städte/100% sicher\")'>y</button>",
            )
        }
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    for wanted in [
        Expectation::url("/日本/東京?q=a b&r=Zürich"),
        Expectation::url(format!("{}日本/東京?q=a b&r=Zürich#über", server.url)),
        Expectation::url_contains("東京?q=a b"),
        Expectation::url_contains("r=Z%c3%bcrich"),
    ] {
        page.goto(&server.url).await.unwrap();
        page.locator("a").click().expect(wanted).await.unwrap();
    }
    page.locator("button")
        .click()
        .expect(Expectation::url("/städte/100% sicher"))
        .await
        .unwrap();
    let got = "/%E6%97%A5%E6%9C%AC/%E6%9D%B1%E4%BA%AC?q=a%20b&r=Z%C3%BCrich";
    let targets = targets.lock().unwrap().clone();
    assert_eq!(
        targets.iter().filter(|t| *t == got).count(),
        4,
        "{targets:?}"
    );

    // `*.localhost` is this machine, whatever the name.
    let host = server.url.replace("127.0.0.1", "münchen.localhost");
    page.goto(host.as_str())
        .expect(Expectation::url(host.as_str()))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

/// That a read takes one answer is counted in `round_trips.rs`.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_handle_reads_its_node_wherever_it_went() {
    let server = support::HttpFixture::html(
        "<!doctype html><p id=p>one</p><p id=gone>gone</p><iframe srcdoc='<p>in</p>'></iframe>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let text = page.locator("#p").element().await.unwrap();
    let gone = page.locator("#gone").element().await.unwrap();
    assert_eq!(text.text().await.unwrap(), "one");

    // What the handle reads is the node, wherever it went.
    page.eval("p.textContent = 'two'; window.kept = gone; gone.remove()")
        .discard()
        .await
        .unwrap();
    assert_eq!(text.text().await.unwrap(), "two");
    assert_eq!(gone.text().await.unwrap(), "gone");
    page.eval("document.querySelector('iframe').contentDocument.body.append(kept)")
        .discard()
        .await
        .unwrap();
    assert_eq!(gone.text().await.unwrap(), "gone");
    // Other searches push it out of what eoka's world remembers.
    for _ in 0..1100 {
        page.locator("#p").element().await.unwrap();
    }
    assert_eq!(text.text().await.unwrap(), "two");

    page.goto(&server.url).await.unwrap();
    let error = text.text().await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::TargetStale);
    browser.close().await.unwrap();
}
