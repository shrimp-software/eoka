use crate::support;

use eoka::{Action, ActionOptions};
use eoka::{ActionOutcome, Destination, Expectation, InputMode, LocatorSpec};

#[tokio::test]
#[ignore = "requires Chrome; checked JSON evaluation"]
async fn function_results_reject_lossy_values_and_enforce_utf8_limits() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    for result in [
        "undefined",
        "NaN",
        "Infinity",
        "9007199254740992",
        "1n",
        "(()=>1)",
        "({nested:undefined})",
        "({n:NaN})",
        "[1,,2]",
        "new Date()",
        "new Map()",
        "({[Symbol('key')]:1})",
        "(()=>{const v={};v.self=v;return v})()",
    ] {
        let function = format!("()=>{{window.calls=(window.calls||0)+1;return {result}}}");
        page.eval("window.calls=0").discard().await.unwrap();
        let error = page
            .eval_fn::<serde_json::Value>(&function, &[])
            .await
            .unwrap_err();
        assert_eq!(
            error.code(),
            eoka::ErrorCode::Serialization,
            "{result}: {error}"
        );
        assert!(
            !error.message().contains("at normalize"),
            "{result}: {error}"
        );
        assert_eq!(page.eval::<u32>("window.calls").await.unwrap(), 1);
    }
    let value: serde_json::Value = page
        .eval_fn(
            "value=>value",
            &[serde_json::json!({"__proto__":42,"items":[null,false,0,""]})],
        )
        .await
        .unwrap();
    assert_eq!(value["__proto__"], 42);
    let text: String = page.eval_fn("()=> 'é'.repeat(524287)", &[]).await.unwrap();
    assert_eq!(text.len(), 1_048_574);
    let error = page
        .eval_fn::<String>("()=> 'é'.repeat(524288)", &[])
        .await
        .unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::ResultTooLarge);
    assert!(matches!(
        error.detail(),
        eoka::Detail::TooLarge {
            maximum_bytes: 1_048_576
        }
    ));
    page.eval_fn("()=>{const v={};v.self=v;return v}", &[])
        .discard()
        .await
        .unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; self-closing popup destination"]
async fn destination_survives_the_origin_window_closing() {
    let server = support::HttpFixture::start(|request| async move {
        if request.target == "/ready" {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        support::Response::html(if request.target == "/origin" {
            "<button id=go onclick=\"window.open('/ready');window.close()\">Continue</button>"
        } else if request.target == "/opener" {
            "<button id=open onclick=\"window.open('/origin')\">Open</button>"
        } else {
            "<button id=ready>Ready</button>"
        })
    })
    .await;
    let browser = support::browser().await;
    // Popup blocking is on, as in stock Chrome: open the origin window with a
    // real click so it is a script-closable popup.
    let parent = browser
        .new_page(&format!("{}opener", server.url))
        .await
        .unwrap();
    parent.locator("#open").click().await.unwrap();
    let origin = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(tab) = browser
                .tabs()
                .await
                .unwrap()
                .into_iter()
                .find(|tab| tab.url.ends_with("/origin"))
            {
                break browser.attach_page(&tab.id).await.unwrap();
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let result = origin
        .locator("#go")
        .click()
        .options(
            ActionOptions::default()
                .with_expect(Some(Expectation::Visible {
                    target: LocatorSpec::css("#ready"),
                }))
                .with_timeout(std::time::Duration::from_secs(4)),
        )
        .strict()
        .await;
    assert!(
        result.is_ok(),
        "{result:?}; tabs: {:?}",
        browser.tabs().await.unwrap()
    );
    let receipt = result.unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    let destination = browser
        .attach_page(receipt.destination_target_id.as_ref().unwrap())
        .await
        .unwrap();
    assert!(destination.url().await.unwrap().ends_with("/ready"));
    assert!(!browser
        .tabs()
        .await
        .unwrap()
        .iter()
        .any(|tab| tab.id == *origin.target_id()));
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; sequential typing target ownership"]
async fn sequential_input_stops_when_the_page_moves_focus() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<input id=password><input id=other>';password.oninput=()=>other.focus()").discard()
        .await.unwrap();
    let error = page
        .locator("#password")
        .fill("fixture-secret")
        .await
        .unwrap_err();
    assert!(
        matches!(error.receipt(), Some(receipt) if receipt.outcome == ActionOutcome::OutcomeUnknown)
    );
    assert_eq!(page.eval::<String>("password.value").await.unwrap(), "f");
    assert_eq!(page.eval::<String>("other.value").await.unwrap(), "");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; login compatibility regression"]
async fn default_fill_delivers_separate_native_input_events_and_preserves_focus() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<input id=email><input id=password hidden><button id=submit disabled>Submit</button>';window.inputs=[];window.previous='';email.onblur=()=>{password.hidden=false;password.focus()};password.oninput=e=>{inputs.push({value:e.target.value,trusted:e.isTrusted});submit.disabled=previous.length===0;previous=e.target.value}").discard().await.unwrap();
    page.locator("#email")
        .fill("test@example.com")
        .await
        .unwrap();
    assert!(page.eval::<bool>("password.hidden").await.unwrap());
    page.act(Action::PressKey { key: "Tab".into() })
        .options(ActionOptions::default())
        .await
        .unwrap();
    page.locator("#password").fill("aé😀").await.unwrap();
    assert_eq!(page.eval::<String>("password.value").await.unwrap(), "aé😀");
    assert_eq!(page.eval::<usize>("inputs.length").await.unwrap(), 3);
    assert!(page
        .eval::<bool>("inputs.every(e=>e.trusted)")
        .await
        .unwrap());
    assert!(!page.eval::<bool>("submit.disabled").await.unwrap());
    assert!(page
        .eval::<bool>("document.activeElement===password")
        .await
        .unwrap());
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; JavaScript diagnostics regression"]
async fn javascript_exception_preserves_the_actual_exception_description() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let error = page
        .eval("throw new TypeError('fixture exception detail')")
        .discard()
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("TypeError: fixture exception detail"),
        "{error}"
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; navigation diagnostics regression"]
async fn failed_navigation_retains_chrome_error_text() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    drop(listener);
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let error = page
        .act(Action::navigate(url))
        .options(ActionOptions::default())
        .strict()
        .await
        .unwrap_err();
    assert!(error.receipt().is_some());
    assert!(
        error.to_string().contains("ERR_CONNECTION_REFUSED"),
        "{error}"
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; explicit input and deadline regression"]
async fn bulk_input_is_explicit_and_partial_sequential_input_never_replays() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<input id=value><input id=locked readonly>';window.hits=0;document.querySelector('#value').oninput=()=>hits++").discard().await.unwrap();
    page.act(Action::Fill {
        target: LocatorSpec::css("#value"),
        value: "bulk".into(),
        input_mode: Some(InputMode::Bulk),
    })
    .options(ActionOptions::default())
    .strict()
    .await
    .unwrap();
    assert_eq!(page.eval::<u32>("hits").await.unwrap(), 1);
    let error = page
        .act(Action::Fill {
            target: LocatorSpec::css("#locked"),
            value: "x".into(),
            input_mode: Some(InputMode::Sequential),
        })
        .options(ActionOptions::default().with_timeout(std::time::Duration::from_millis(100)))
        .strict()
        .await
        .unwrap_err();
    assert!(error.to_string().contains("readonly"), "{error}");
    let error = page
        .act(Action::Fill {
            target: LocatorSpec::css("#value"),
            value: "x".repeat(5000),
            input_mode: Some(InputMode::Sequential),
        })
        .options(ActionOptions::default().with_timeout(std::time::Duration::from_millis(100)))
        .strict()
        .await
        .unwrap_err();
    assert!(
        matches!(error.receipt(), Some(receipt) if receipt.outcome == ActionOutcome::OutcomeUnknown)
    );
    let partial: String = page
        .eval("document.querySelector('#value').value")
        .await
        .unwrap();
    assert!(!partial.is_empty() && partial.len() < 5000);
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(
        page.eval::<String>("document.querySelector('#value').value")
            .await
            .unwrap(),
        partial
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; scoped evaluation regression"]
async fn function_evaluation_has_fresh_locals_and_calls_once() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let function = "(value)=>{const local=value;window.calls=(window.calls||0)+1;return local}";
    for _ in 0..2 {
        let value: String = page
            .eval_fn(function, &[serde_json::json!("quoted ' \" 😀")])
            .await
            .unwrap();
        assert_eq!(value, "quoted ' \" 😀");
    }
    assert_eq!(page.eval::<u32>("calls").await.unwrap(), 2);
    let error = page
        .eval_fn("async()=>{throw new Error('promise rejection')}", &[])
        .discard()
        .await
        .unwrap_err();
    assert!(error.to_string().contains("promise rejection"));
    assert!(page
        .eval_fn::<serde_json::Value>(function, &[serde_json::json!(9007199254740993u64)])
        .await
        .is_err());
    assert_eq!(page.eval::<u32>("calls").await.unwrap(), 2);
    let commented = "(value)=>value+1 // trailing comment";
    let value: u32 = page.eval_fn(commented, &[1.into()]).await.unwrap();
    assert_eq!(value, 2);
    page.eval_fn(commented, &[1.into()])
        .discard()
        .await
        .unwrap();
    page.eval_fn(commented, &[1.into()])
        .no_await()
        .discard()
        .await
        .unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; popup and application readiness regression"]
async fn click_follows_the_matching_popup_and_waits_for_its_application() {
    let server = support::HttpFixture::html("<button id=ready disabled>Ready</button><script>setTimeout(()=>{document.querySelector('#ready').disabled=false},250)</script>").await;
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval_fn("url=>{const link=document.createElement('a');link.id='login';link.href=url;link.target='_blank';link.textContent='Login';document.body.append(link)}", &[serde_json::json!(server.url)]).discard().await.unwrap();
    let receipt = page
        .locator("#login")
        .click()
        .options(
            ActionOptions::default()
                .with_expect(Some(Expectation::All {
                    conditions: vec![
                        Expectation::Url {
                            value: server.url.clone(),
                            matching: eoka::TextMatch::Exact,
                        },
                        Expectation::Enabled {
                            target: LocatorSpec::css("#ready"),
                            enabled: true,
                        },
                    ],
                }))
                // A new window's first navigation takes over 3s on the
                // Windows CI runners; the test is about which target is
                // verified, not how fast.
                .with_timeout(std::time::Duration::from_secs(10))
                .with_destination(Destination::CurrentOrNew),
        )
        .strict()
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    assert_ne!(
        receipt.destination_target_id.as_ref(),
        Some(page.target_id())
    );
    assert_eq!(page.url().await.unwrap(), "about:blank");
    let destination = browser
        .attach_page(receipt.destination_target_id.as_ref().unwrap())
        .await
        .unwrap();
    assert!(destination
        .eval::<bool>("!document.querySelector('#ready').disabled")
        .await
        .unwrap());
    browser.close().await.unwrap();
}
