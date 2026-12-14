use crate::support;

use eoka::{Action, ActionOptions, ActionOutcome, DispatchState, Expectation, Frame, LocatorSpec};
use std::time::{Duration, Instant};

fn expected_text(selector: &str, value: &str) -> ActionOptions {
    ActionOptions::expecting(Expectation::Text {
        target: LocatorSpec::css(selector),
        value: value.into(),
        matching: eoka::TextMatch::Exact,
    })
    .with_timeout(std::time::Duration::from_secs(5))
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn actions_reject_ambiguity_and_missing_expectations_without_input() {
    let server=support::HttpFixture::html("<button onclick='window.hits++'>a</button><button>b</button><p id=result>pending</p><script>window.hits=0</script>").await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let err = page
        .locator("button")
        .click()
        .options(expected_text("#result", "done"))
        .strict()
        .await
        .unwrap_err();
    assert!(
        matches!(err.receipt(), Some(receipt) if err.code() == "ambiguous_target" && receipt.outcome==ActionOutcome::NotDispatched)
    );
    let err = page
        .locator("button")
        .first()
        .click()
        .strict()
        .await
        .unwrap_err();
    assert!(err.receipt().is_some() && err.code() == "expectation_required");
    assert_eq!(page.eval::<u32>("window.hits").await.unwrap(), 0);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn actions_wait_for_replacement_and_verify_one_click() {
    let server=support::HttpFixture::html("<button id=go disabled>Go</button><p id=result>pending</p><script>window.hits=0;setTimeout(()=>{document.querySelector('#go').outerHTML=\"<button id=go onclick=\"+JSON.stringify(\"window.hits++;document.querySelector('#result').textContent='done'\")+\">Go</button>\"},150)</script>").await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let receipt = page
        .locator("#go")
        .click()
        .options(expected_text("#result", "done"))
        .strict()
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    assert_eq!(receipt.dispatch, DispatchState::Acknowledged);
    assert_eq!(page.eval::<u32>("window.hits").await.unwrap(), 1);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn fill_select_and_navigation_verify_intrinsic_results() {
    let server=support::HttpFixture::html("<input id=name><select id=choice><option value=a>A</option><option value=b>B</option></select>").await;
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.act(Action::navigate(&server.url))
        .options(ActionOptions::default())
        .strict()
        .await
        .unwrap();
    page.locator("#name").fill("secret").strict().await.unwrap();
    let receipt = page.locator("#name").fill("secret").strict().await.unwrap();
    assert!(receipt.already_satisfied);
    assert_eq!(receipt.dispatch, DispatchState::NotSent);
    page.locator("#choice")
        .select(["b"])
        .strict()
        .await
        .unwrap();
    assert_eq!(
        page.eval::<String>("document.querySelector('#choice').value")
            .await
            .unwrap(),
        "b"
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn goto_checks_its_expectation_on_the_new_document() {
    let server = support::HttpFixture::html("<h1>Item</h1>").await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    // Pages of one template: the heading is on both, and only the new
    // document's counts.
    let receipt = page
        .goto(format!("{}?page=2", server.url))
        .expect(Expectation::visible("h1"))
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    assert!(page.url().await.unwrap().ends_with("?page=2"));
    let receipt = page
        .act(Action::reload())
        .expect(Expectation::visible("h1"))
        .await
        .unwrap();
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    // A fragment may only scroll this document, which proves nothing.
    let error = page
        .goto(format!("{}?page=2#top", server.url))
        .expect(Expectation::visible("h1"))
        .await
        .unwrap_err();
    assert_eq!(error.code(), "expectation_already_satisfied");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn action_deadline_reports_unknown_without_replaying() {
    let server=support::HttpFixture::html("<button id=go onclick='window.hits++'>Go</button><p id=result>pending</p><script>window.hits=0</script>").await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let mut options = expected_text("#result", "done");
    options.timeout_ms = 1000;
    let started = Instant::now();
    // Native, so the click lands well inside the one-second deadline.
    let err = page
        .act(Action::Click {
            target: "#go".into(),
            pace: Some(eoka::Pace::Native),
            count: eoka::ClickCount::Single,
        })
        .options(options)
        .strict()
        .await
        .unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(
        matches!(err.receipt(), Some(receipt) if receipt.outcome==ActionOutcome::OutcomeUnknown)
    );
    assert_eq!(page.eval::<u32>("window.hits").await.unwrap(), 1);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn overlays_and_motion_are_waited_out_before_a_single_click() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML=`<button id=go style='position:absolute;left:50px;top:50px' onclick=\"window.hits++;document.getElementById('result').textContent='done'\">Go</button><p id=result>pending</p><div id=cover style='position:fixed;inset:0;background:white'></div>`;window.hits=0;let n=0;const timer=setInterval(()=>{document.getElementById('go').style.left=(50+(n++%2)*50)+'px'},15);setTimeout(()=>{clearInterval(timer);document.getElementById('cover').remove()},200)").discard().await.unwrap();
    page.locator("#go")
        .click()
        .options(expected_text("#result", "done"))
        .strict()
        .await
        .unwrap();
    assert_eq!(page.eval::<u32>("window.hits").await.unwrap(), 1);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn queue_wait_consumes_the_same_deadline_and_does_not_dispatch() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML=`<button id=go onclick='window.hits++'>Go</button><p id=result>pending</p>`;window.hits=0").discard().await.unwrap();
    let first = page.clone();
    let task = tokio::spawn(async move {
        let mut options = expected_text("#result", "done");
        options.timeout_ms = 10_000;
        first.locator("#go").click().options(options).strict().await
    });
    page.wait_until(eoka::Expectation::visible(eoka::LocatorSpec::text("Go")))
        .timeout(Duration::from_secs(1))
        .await
        .unwrap();
    // A fresh browser's first frame can take seconds on a loaded runner, and
    // the first click waits for one; the holder keeps the queue for 10s.
    tokio::time::timeout(Duration::from_secs(8), async {
        while page.eval::<u32>("window.hits").await.unwrap() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("first action must dispatch before testing queue timeout");
    let mut options = expected_text("#result", "done");
    options.timeout_ms = 80;
    let start = Instant::now();
    let error = page
        .locator("#go")
        .click()
        .options(options)
        .strict()
        .await
        .unwrap_err();
    assert!(start.elapsed() < Duration::from_millis(300));
    assert!(
        matches!(error.receipt(), Some(receipt) if receipt.outcome==ActionOutcome::NotDispatched)
    );
    page.eval("document.querySelector('#result').textContent='done'")
        .discard()
        .await
        .unwrap();
    task.await.unwrap().unwrap();
    assert_eq!(page.eval::<u32>("window.hits").await.unwrap(), 1);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn abort_after_mouse_down_releases_input_before_the_next_action() {
    // A human click takes as long as Fitts's law gives the move.
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<button id=go>Go</button><input id=field><p id=result>pending</p>';window.down=0;window.up=0;document.addEventListener('mousedown',()=>window.down++);document.addEventListener('mouseup',()=>window.up++)").discard().await.unwrap();
    let first = page.clone();
    let task = tokio::spawn(async move {
        first
            .act(Action::Click {
                target: LocatorSpec::css("#go"),
                pace: Some(eoka::Pace::Human),
                count: eoka::ClickCount::Single,
            })
            .options(
                expected_text("#result", "done").with_timeout(std::time::Duration::from_secs(10)),
            )
            .strict()
            .await
    });
    tokio::time::timeout(Duration::from_secs(8), async {
        while page.eval::<u32>("window.down").await.unwrap() == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    task.abort();
    let _ = task.await;
    // Machine-speed keys: a human fill would click the field.
    page.act(Action::Fill {
        target: LocatorSpec::css("#field"),
        value: "next".into(),
        input_mode: Some(eoka::InputMode::Sequential),
    })
    .await
    .unwrap();
    assert_eq!(page.eval::<u32>("window.up").await.unwrap(), 1);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn pinned_handles_never_click_replacements_and_already_true_expectations_reject() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval(
        "document.body.innerHTML='<button id=go>Go</button><p id=result>pending</p>';window.hits=0",
    )
    .discard()
    .await
    .unwrap();
    let done = Expectation::Text {
        target: LocatorSpec::css("#result"),
        value: "done".into(),
        matching: eoka::TextMatch::Exact,
    };
    let original = page.locator("#go").element().await.unwrap();
    page.eval("document.getElementById('go').outerHTML=`<button id=go onclick=\"window.hits++;document.getElementById('result').textContent='done'\">Replacement</button>`").discard().await.unwrap();
    assert!(original.click().await.is_err());
    assert_eq!(page.eval::<u32>("window.hits").await.unwrap(), 0);
    page.locator("#go")
        .click()
        .expect(done.clone())
        .await
        .unwrap();
    let error = page.locator("#go").click().expect(done).await.unwrap_err();
    assert!(
        matches!(error.receipt(), Some(receipt) if error.code() == "expectation_already_satisfied" && receipt.dispatch==DispatchState::NotSent)
    );
    assert_eq!(page.eval::<u32>("window.hits").await.unwrap(), 1);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local frame action fixture"]
async fn framed_actions_wait_for_parent_interception() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML=`<iframe name=child srcdoc=\"<button onclick='this.textContent=String(Number(this.textContent)+1)'>0</button>\"></iframe><div id=cover style='position:fixed;inset:0;background:white'></div>`").discard().await.unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(frame) = page
                .frames()
                .await
                .unwrap()
                .into_iter()
                .find(|f| f.info.name.as_deref() == Some("child"))
            {
                break frame.info.id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let locator = page.locator("button").in_frame(frame.clone());
    let options = ActionOptions::expecting(Expectation::Text {
        target: locator.specification(),
        value: "1".into(),
        matching: eoka::TextMatch::Exact,
    })
    // Room for the human pointer path a stealth page's first click takes.
    .with_timeout(std::time::Duration::from_secs(5));
    page.eval("setTimeout(()=>document.getElementById('cover').remove(),150)")
        .discard()
        .await
        .unwrap();
    locator.click().options(options).strict().await.unwrap();
    assert_eq!(
        page.eval::<String>("document.querySelector('button').textContent")
            .frame(Frame::Id(frame.clone()))
            .await
            .unwrap(),
        "1"
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; durable intent refusal must emit no input"]
async fn refused_dispatch_does_not_send_a_cleanup_mouse_up() {
    struct RefusePrimary;
    impl eoka::DispatchObserver for RefusePrimary {
        fn before_dispatch(&self, phase: eoka::DispatchPhase) -> eoka::ObserverFuture<'_> {
            let preparation = phase == eoka::DispatchPhase::Preparation;
            Box::pin(async move {
                if preparation {
                    Ok(())
                } else {
                    Err("intent storage unavailable".into())
                }
            })
        }
    }
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<button id=go>Go</button><input id=field><p id=result>pending</p>';window.inputEvents=0;for(const type of ['mousedown','mouseup','click'])document.addEventListener(type,()=>window.inputEvents++)").discard().await.unwrap();
    let mut options = expected_text("#result", "done");
    options.observer = Some(std::sync::Arc::new(RefusePrimary));
    let error = page
        .locator("#go")
        .click()
        .options(options)
        .strict()
        .await
        .unwrap_err();
    assert!(
        matches!(error.receipt(), Some(receipt) if receipt.outcome==ActionOutcome::NotDispatched && !receipt.cleanup_pending)
    );
    // Machine-speed keys: a human fill would click the field.
    page.act(Action::Fill {
        target: LocatorSpec::css("#field"),
        value: "next".into(),
        input_mode: Some(eoka::InputMode::Sequential),
    })
    .await
    .unwrap();
    assert_eq!(page.eval::<u32>("window.inputEvents").await.unwrap(), 0);
    browser.close().await.unwrap();
}

// Typed keys are reserved before their keydown; a refused keydown must not
// leave a reservation that a later cleanup turns into a stray keyup.
#[tokio::test]
#[ignore = "requires Chrome; durable intent refusal must emit no input"]
async fn refused_human_typing_sends_no_cleanup_key_up() {
    struct RefuseAfter(std::sync::atomic::AtomicUsize);
    impl eoka::DispatchObserver for RefuseAfter {
        fn before_dispatch(&self, phase: eoka::DispatchPhase) -> eoka::ObserverFuture<'_> {
            let preparation = phase == eoka::DispatchPhase::Preparation;
            Box::pin(async move {
                if preparation || self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
                    Ok(())
                } else {
                    Err("intent storage unavailable".into())
                }
            })
        }
    }
    struct RefusePrimary;
    impl eoka::DispatchObserver for RefusePrimary {
        fn before_dispatch(&self, phase: eoka::DispatchPhase) -> eoka::ObserverFuture<'_> {
            let preparation = phase == eoka::DispatchPhase::Preparation;
            Box::pin(async move {
                if preparation {
                    Ok(())
                } else {
                    Err("intent storage unavailable".into())
                }
            })
        }
    }
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<input id=field>';window.keys=0;for(const type of ['keydown','keyup'])document.addEventListener(type,()=>window.keys++)").discard().await.unwrap();
    for text in ["a", "A"] {
        let mut options = ActionOptions::expecting(Expectation::Value {
            target: LocatorSpec::css("#field"),
            value: text.into(),
        });
        options.observer = Some(std::sync::Arc::new(RefusePrimary));
        let error = page
            .act(Action::Type {
                target: Some(LocatorSpec::css("#field")),
                text: text.into(),
                input_mode: Some(eoka::InputMode::Human),
            })
            .options(options)
            .strict()
            .await
            .unwrap_err();
        assert!(
            matches!(error.receipt(), Some(receipt) if receipt.outcome==ActionOutcome::NotDispatched && !receipt.cleanup_pending),
            "{error:?}"
        );
    }
    page.locator("#field").fill("next").await.unwrap();
    page.release_all_inputs().await.unwrap();
    // Only the fill's own four keys, each down and up.
    assert_eq!(page.eval::<u32>("window.keys").await.unwrap(), 8);

    // Refused mid-action: "a" goes down and up, then the keydown of "b" is
    // refused. Cleanup must not send a keyup for the "b" that never went down.
    // The field has focus, so human typing presses no focus click first.
    page.eval("document.querySelector('#field').value='';document.querySelector('#field').focus();window.log=[];for(const type of ['keydown','keyup'])document.addEventListener(type,e=>log.push(type+':'+e.key))").discard().await.unwrap();
    let mut options = ActionOptions::expecting(Expectation::Value {
        target: LocatorSpec::css("#field"),
        value: "ab".into(),
    });
    options.observer = Some(std::sync::Arc::new(RefuseAfter(0.into())));
    page.act(Action::Type {
        target: Some(LocatorSpec::css("#field")),
        text: "ab".into(),
        input_mode: Some(eoka::InputMode::Human),
    })
    .options(options)
    .strict()
    .await
    .unwrap_err();
    page.release_all_inputs().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let log: Vec<String> = page.eval("log").await.unwrap();
    assert_eq!(log, ["keydown:a", "keyup:a"]);
    browser.close().await.unwrap();
}

// Engine human clicks followed a fixed 24-point path; they now follow the
// shared HumanSpeed::Normal profile, which scales with distance.
#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn a_human_click_follows_the_shared_profile_from_the_pointer() {
    let server = support::HttpFixture::html("<div style='height:500px'></div><button id=go style='margin-left:600px' onclick=\"document.querySelector('#result').textContent='done'\">Go</button><p id=result>pending</p><script>window.moves=[];addEventListener('mousemove',e=>{if(e.isTrusted)moves.push([e.clientX,e.clientY,e.movementX,e.movementY])});window.downs=[];addEventListener('mousedown',e=>downs.push([e.offsetX,e.offsetY]))</script>").await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.mouse().move_to(5.0, 5.0).await.unwrap();
    page.eval::<serde_json::Value>("moves=[]").await.unwrap();
    page.act(Action::Click {
        target: LocatorSpec::css("#go"),
        pace: Some(eoka::Pace::Human),
        count: eoka::ClickCount::Single,
    })
    .options(expected_text("#result", "done").with_timeout(std::time::Duration::from_secs(10)))
    .strict()
    .await
    .unwrap();
    let moves: Vec<(f64, f64, f64, f64)> = page.eval("moves").await.unwrap();
    // A path, not a jump: Chrome delivers the moves at its frame rate, so
    // the count depends on it; a long move still takes many.
    assert!(moves.len() >= 10, "{} moves", moves.len());
    let first = moves[0];
    assert!(
        first.0 < 60.0 && first.1 < 60.0,
        "path did not start at the pointer: {first:?}"
    );
    // A mouse never reports a move without movement; paths used to repeat
    // their starting point. eoka never sends one pixel twice in a row, but
    // Chrome on macOS sometimes adds its own zero-movement move where the
    // pointer pauses at the overshoot's turn, so allow one after the start.
    assert!(
        first.2 != 0.0 || first.3 != 0.0,
        "path repeated its starting point: {moves:?}"
    );
    assert!(
        moves.iter().filter(|m| m.2 == 0.0 && m.3 == 0.0).count() <= 1,
        "zero-movement mousemoves: {moves:?}"
    );

    // Repeated human clicks aim at varying points inside the target instead
    // of its exact centre every time.
    for _ in 0..5 {
        page.act(Action::Click {
            target: LocatorSpec::css("#go"),
            pace: Some(eoka::Pace::Human),
            count: eoka::ClickCount::Single,
        })
        .options(ActionOptions::default().with_timeout(std::time::Duration::from_secs(10)))
        .await
        .unwrap();
    }
    let (width, height): (f64, f64) = page
        .eval("(()=>{const r=document.querySelector('#go').getBoundingClientRect();return [r.width,r.height]})()")
        .await
        .unwrap();
    let downs: Vec<(f64, f64)> = page.eval("downs").await.unwrap();
    assert_eq!(downs.len(), 6);
    assert!(
        downs
            .iter()
            .all(|(x, y)| (0.0..width).contains(x) && (0.0..height).contains(y)),
        "{downs:?}"
    );
    let distinct = downs
        .iter()
        .map(|(x, y)| format!("{x:.0},{y:.0}"))
        .collect::<std::collections::HashSet<_>>();
    assert!(distinct.len() >= 3, "human clicks landed on {distinct:?}");

    // A human hover ends on its own move: the path stops one point short.
    page.eval::<serde_json::Value>("moves=[]").await.unwrap();
    page.act(Action::Hover {
        target: LocatorSpec::css("#result"),
        pace: Some(eoka::Pace::Human),
    })
    .options(ActionOptions::default().with_timeout(std::time::Duration::from_secs(10)))
    .strict()
    .await
    .unwrap();
    let moves: Vec<(f64, f64, f64, f64)> = page.eval("moves").await.unwrap();
    assert!(
        moves.iter().all(|m| m.2 != 0.0 || m.3 != 0.0),
        "zero-movement mousemove on hover: {moves:?}"
    );
    browser.close().await.unwrap();
}

// Durable observers write a record per call; a human move sends a command per
// mouse tick, so preparation intent is announced once per action.
#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn a_human_click_announces_preparation_once_and_each_primary_command() {
    #[derive(Default)]
    struct Count {
        preparation: std::sync::atomic::AtomicUsize,
        primary: std::sync::atomic::AtomicUsize,
    }
    impl eoka::DispatchObserver for Count {
        fn before_dispatch(&self, phase: eoka::DispatchPhase) -> eoka::ObserverFuture<'_> {
            let preparation = phase == eoka::DispatchPhase::Preparation;
            let counter = if preparation {
                &self.preparation
            } else {
                &self.primary
            };
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }
    }
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML=\"<button id=go style='margin:400px' onclick=\\\"document.querySelector('#result').textContent='done'\\\">Go</button><p id=result>pending</p>\"").discard().await.unwrap();
    page.mouse().move_to(5.0, 5.0).await.unwrap();
    let count = std::sync::Arc::new(Count::default());
    let mut options =
        expected_text("#result", "done").with_timeout(std::time::Duration::from_secs(10));
    options.observer = Some(count.clone());
    page.act(Action::Click {
        target: LocatorSpec::css("#go"),
        pace: Some(eoka::Pace::Human),
        count: eoka::ClickCount::Single,
    })
    .options(options)
    .strict()
    .await
    .unwrap();
    assert_eq!(
        count.preparation.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(count.primary.load(std::sync::atomic::Ordering::SeqCst), 2);
    browser.close().await.unwrap();
}

// A human click aims off-centre; a target that grows on hover keeps its
// centre, so the pre-press check (which compares centres) still passes, for
// locators and for pinned Element handles, which cannot retry preparation.
#[tokio::test]
#[ignore = "requires Chrome; local action fixture"]
async fn human_clicks_land_on_targets_that_grow_on_hover() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML=\"<style>#go{margin:200px;width:160px;height:60px;transition:transform .1s}#go:hover{transform:scale(1.15)}</style><button id=go onclick='window.hits++'>Go</button>\";window.hits=0").discard().await.unwrap();
    let options = || ActionOptions::default().with_timeout(std::time::Duration::from_secs(10));
    for _ in 0..4 {
        page.act(Action::Click {
            target: LocatorSpec::css("#go"),
            pace: Some(eoka::Pace::Human),
            count: eoka::ClickCount::Single,
        })
        .options(options())
        .await
        .unwrap();
        page.mouse().move_to(5.0, 5.0).await.unwrap();
    }
    let element = page.locator("#go").element().await.unwrap();
    for _ in 0..4 {
        element
            .click()
            .human()
            .timeout(Duration::from_secs(10))
            .await
            .unwrap();
        page.mouse().move_to(5.0, 5.0).await.unwrap();
    }
    assert_eq!(page.eval::<u32>("window.hits").await.unwrap(), 8);
    browser.close().await.unwrap();
}
