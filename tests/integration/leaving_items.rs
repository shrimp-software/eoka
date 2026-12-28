//! List items that animate out beside the item that replaces them, as Vue and
//! Svelte transitions leave them: for a moment a strict locator matches both.

use std::time::{Duration, Instant};

use crate::support::{self, HttpFixture};
use eoka::{ActionOptions, Destination, ErrorCode, Expectation, LocatorSpec, Page};

/// `swap` puts the saved row next to the temporary one and lets the temporary
/// one fade out: it is removed in a task after its animation ended. `log`
/// names the rows whose button was pressed.
const PAGE: &str = "<!doctype html><meta charset=utf-8><body>
<p id=log></p><div id=other>.</div><ul id=list></ul><div id=host></div><script>
const row=id=>{const li=document.createElement('li');li.id=id;li.className='tea';li.innerHTML='Tea <button>Delete Tea</button>';
li.querySelector('button').onclick=()=>{log.textContent+=id;if(id==='saved')leave(li)};return li};
const leave=(li,ms=600,late=20)=>{li.animate([{opacity:1},{opacity:0}],{duration:ms,fill:'forwards'}).onfinish=()=>setTimeout(()=>li.remove(),late)};
const swap=(root,first,late)=>{const temp=row('temp'),saved=row('saved');root.append(...(first?[temp,saved]:[saved,temp]));leave(temp,600,late)};
const vueSwap=()=>{const temp=row('temp');temp.style.transition='opacity .4s';list.append(temp,row('saved'));
temp.ontransitionend=()=>temp.remove();setTimeout(()=>temp.style.opacity=0,20)};
const twins=()=>list.append(row('a'),row('b'));
const spin=(el,iterations,duration=1000)=>{el.animate([{rotate:'0deg'},{rotate:'360deg'}],{duration,iterations})};
</script>";

const DELETE: &str = "role:button:Delete Tea";
/// Long enough for a slow runner; nothing here should come near it.
const TIMEOUT: Duration = Duration::from_secs(20);

async fn run(page: &Page, script: &str) {
    let script = format!("(() => {{ {script}; return null }})()");
    page.eval::<Option<bool>>(script.as_str()).await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_action_waits_for_the_leaving_item_and_uses_the_one_that_stays() {
    let browser = support::browser().await;
    let fixture = HttpFixture::html(PAGE).await;
    let page = browser.new_blank_page().await.unwrap();
    let within = LocatorSpec::css("button").within(LocatorSpec::css("li.tea"));
    for (name, swap, target) in [
        ("old first", "swap(list,true)", DELETE.into()),
        ("old last", "swap(list,false)", DELETE.into()),
        // As on a machine too busy to run the removal soon.
        ("removed late", "swap(list,true,250)", DELETE.into()),
        // Starts its transition a little late, as Vue does.
        ("css transition", "vueSwap()", DELETE.into()),
        ("a scope that matches twice", "swap(list,true)", within),
        (
            "shadow root",
            "swap(host.attachShadow({mode:'open'}),true)",
            LocatorSpec::css("li.tea button"),
        ),
    ] {
        page.goto(&fixture.url).await.unwrap();
        run(&page, swap).await;
        page.locator(target)
            .click()
            .expect(Expectation::text("#log", "saved"))
            .timeout(TIMEOUT)
            .await
            .unwrap_or_else(|error| panic!("{name}: {error}"));
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn expectations_wait_for_the_leaving_item() {
    let browser = support::browser().await;
    let fixture = HttpFixture::html(PAGE).await;
    let page = browser.new_blank_page().await.unwrap();
    page.goto(&fixture.url).await.unwrap();

    run(&page, "swap(list,true)").await;
    page.wait_until(Expectation::text("li.tea", "Tea Delete Tea"))
        .timeout(TIMEOUT)
        .await
        .unwrap();

    // Both the check before the click and the one after it see two rows.
    for destination in [Destination::Current, Destination::CurrentOrNew] {
        run(
            &page,
            "list.replaceChildren();swap(list,true);
            other.onclick=()=>{list.replaceChildren();swap(list,false);
            for(const button of list.querySelectorAll('button'))button.textContent='Done'}",
        )
        .await;
        page.locator("#other")
            .click()
            .expect(Expectation::text("li.tea button", "Done"))
            .destination(destination)
            .timeout(TIMEOUT)
            .await
            .unwrap();
    }
    run(&page, "list.replaceChildren();swap(list,true)").await;
    page.locator(DELETE)
        .click()
        .expect(Expectation::hidden(DELETE))
        .timeout(TIMEOUT)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_ambiguous_target_still_fails_at_once_unless_a_match_animates() {
    let browser = support::browser().await;
    let fixture = HttpFixture::html(PAGE).await;
    let page = browser.new_blank_page().await.unwrap();
    for (name, script) in [
        ("still page", ""),
        ("endless spinner elsewhere", "spin(other,Infinity)"),
        ("finite animation elsewhere", "spin(other,60)"),
        ("endless animation on a match", "spin(a,Infinity)"),
        (
            "paused animation on a match",
            "spin(a,60);a.getAnimations()[0].pause()",
        ),
        ("hover transition", "a.style.transition='color .2s'"),
    ] {
        page.goto(&fixture.url).await.unwrap();
        run(&page, &format!("twins();{script}")).await;
        // The quickest of a few tries: a loaded runner can hold one up.
        let mut quickest = Duration::MAX;
        for _ in 0..3 {
            let started = Instant::now();
            let clicked = page.locator(DELETE).click().timeout(TIMEOUT).await;
            quickest = quickest.min(started.elapsed());
            let error = clicked.unwrap_err();
            assert_eq!(error.code(), ErrorCode::AmbiguousTarget, "{name}");
            assert!(error.message().contains("matched 2 elements"), "{error}");
            let waited = page
                .wait_until(Expectation::visible(DELETE))
                .timeout(TIMEOUT)
                .await;
            assert_eq!(waited.unwrap_err().code(), ErrorCode::AmbiguousTarget);
        }
        assert!(quickest < Duration::from_secs(1), "{name}: {quickest:?}");
        assert_eq!(
            page.locator("#log")
                .element()
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
            ""
        );
    }

    // An animation that goes on too long, and an action that may not wait.
    for (name, options) in [
        ("long animation", ActionOptions::default()),
        ("fail fast", ActionOptions::default().fail_fast()),
    ] {
        page.goto(&fixture.url).await.unwrap();
        run(&page, "twins();spin(a,60)").await;
        let error = page
            .locator(DELETE)
            .click()
            .options(options)
            .await
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::AmbiguousTarget, "{name}");
        assert_eq!(
            page.locator("#log")
                .element()
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
            ""
        );
    }
}
