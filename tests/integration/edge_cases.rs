//! Edge cases found by probing: navigations that wait on their server,
//! Unicode text in locators and expectations, blank queries, and input that
//! navigates away mid-action.

use std::future::IntoFuture;
use std::time::{Duration, Instant};

use crate::support::{self, HttpFixture, Response};
use eoka::{ErrorCode, Expectation, LocatorSpec};

/// Far below the 5s CDP timeout that a held command would wait out.
const QUICK: Duration = Duration::from_secs(3);

/// `/slow` never answers; every other path serves a small page.
async fn server() -> HttpFixture {
    HttpFixture::start(|request| async move {
        match request.target.as_str() {
            "/slow" => std::future::pending().await,
            "/link" => Response::html(r#"<a id="slow" href="/slow">slow</a>"#),
            "/navigates" => Response::html(
                r#"<input id="field" oninput="if (this.value.length === 3) location = '/done'">"#,
            ),
            "/scroll-locked" => Response::html(concat!(
                r#"<body style="position:fixed;inset:0 0 auto 0;margin:0">"#,
                r#"<div style="height:3000px"></div><a id="far" href="/done">far</a>"#,
            )),
            "/reloads-on-focus" => {
                Response::html(r#"<input id="field" onfocus="location.reload()">"#)
            }
            "/text" => Response::html(concat!(
                "<meta charset=utf-8>",
                r#"<button id="nfd" onclick="out.textContent = 'nfd'">Cafe&#x301; menu</button>"#,
                r#"<button id="zw" onclick="out.textContent = 'zw'">Check&#x200B;out</button>"#,
                r#"<button id="shy" onclick="out.textContent = 'shy'">Bestell&shy;ung</button>"#,
                r#"<input id="name" aria-label="Nom de l'e&#x301;quipe">"#,
                r#"<p id="out">-</p><p id="caption">Re&#x301;sume&#x301;&#x200B;</p>"#,
            )),
            _ => Response::html(r#"<h1 id="done">done</h1>"#),
        }
    })
    .await
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_goto_that_misses_its_deadline_stops_and_the_tab_answers_again() {
    let server = server().await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();

    let error = page
        .goto(format!("{}slow", server.url))
        .timeout(Duration::from_secs(1))
        .await
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::ActionTimeout, "{error}");
    assert!(error.to_string().contains("during navigation"), "{error}");

    // Chrome holds the page's commands while a navigation waits on its
    // server; the abandoned one was stopped, so the old page answers.
    let started = Instant::now();
    assert_eq!(page.eval::<i64>("1 + 1").await.unwrap(), 2);
    assert!(started.elapsed() < QUICK, "took {:?}", started.elapsed());
    assert_eq!(page.url().await.unwrap(), server.url);

    // A dropped call stops its navigation too.
    let dropped = tokio::time::timeout(
        Duration::from_millis(300),
        page.goto(format!("{}slow", server.url)).into_future(),
    )
    .await;
    assert!(dropped.is_err(), "the goto cannot finish: {dropped:?}");
    let started = Instant::now();
    page.goto(format!("{}done", server.url))
        .expect(Expectation::visible("#done"))
        .await
        .unwrap();
    assert!(started.elapsed() < QUICK, "took {:?}", started.elapsed());
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_goto_replaces_a_navigation_still_waiting_for_its_server() {
    let server = server().await;
    // Also the deadline of the navigation at the end, on a runner that may stall.
    let browser = support::launch(|c| c.cdp_timeout = Duration::from_secs(5)).await;
    let page = browser
        .new_page(&format!("{}link", server.url))
        .await
        .unwrap();
    page.locator("#slow").click().await.unwrap();

    // Reads wait for the navigation, and say so when they give up.
    let error = page.eval::<i64>("1").await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::Unresponsive, "{error}");
    assert!(
        error.to_string().contains("/slow waits for the server"),
        "{error}"
    );

    // A new navigation replaces the pending one, expectation included.
    let started = Instant::now();
    page.goto(format!("{}done", server.url))
        .expect(Expectation::visible("#done"))
        .await
        .unwrap();
    assert!(started.elapsed() < QUICK, "took {:?}", started.elapsed());
    assert_eq!(page.url().await.unwrap(), format!("{}done", server.url));
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn text_matches_across_unicode_normalization_and_invisible_characters() {
    let server = server().await;
    let browser = support::browser().await;
    let page = browser
        .new_page(&format!("{}text", server.url))
        .await
        .unwrap();

    // The page writes "e" plus a combining accent; the query is composed "é".
    for (locator, clicked) in [
        ("text:Café menu", "nfd"),
        ("role:button:café", "nfd"),
        ("text:Checkout", "zw"),
        ("text:Bestellung", "shy"),
    ] {
        page.locator(locator)
            .click()
            .expect(Expectation::text("#out", clicked))
            .timeout(QUICK)
            .await
            .unwrap_or_else(|error| panic!("{locator}: {error}"));
        page.eval::<()>("out.textContent = '-'")
            .discard()
            .await
            .unwrap();
    }
    page.locator("label:l'équipe")
        .fill("Équipe")
        .timeout(QUICK)
        .await
        .unwrap();
    page.wait_until(Expectation::text("#caption", "Résumé"))
        .timeout(QUICK)
        .await
        .unwrap();
    page.wait_until(Expectation::text_contains("#caption", "sumé"))
        .timeout(QUICK)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn blank_text_queries_are_refused_instead_of_matching_everything() {
    let server = server().await;
    let browser = support::browser().await;
    let page = browser
        .new_page(&format!("{}text", server.url))
        .await
        .unwrap();

    for spec in [
        LocatorSpec::text(""),
        LocatorSpec::text(" \u{200B} "),
        LocatorSpec::label("\t"),
    ] {
        let error = page.locator(spec.clone()).count().await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{spec}: {error}");
        let error = page.locator(spec.clone()).click().await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{spec}: {error}");
        assert!(error
            .receipt()
            .is_some_and(|r| r.dispatch == eoka::DispatchState::NotSent));
    }
    let error = "text:   ".parse::<LocatorSpec>().unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert_eq!(page.eval::<String>("out.textContent").await.unwrap(), "-");
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn input_that_navigates_away_mid_fill_reports_a_stale_target() {
    let server = server().await;
    let browser = support::browser().await;
    let page = browser
        .new_page(&format!("{}navigates", server.url))
        .await
        .unwrap();

    let error = page.locator("#field").fill("abcdef").await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetStale, "{error}");
    assert!(
        error.to_string().contains("document was replaced"),
        "{error}"
    );
    let receipt = error
        .receipt()
        .expect("an action error carries its receipt");
    assert_ne!(receipt.dispatch, eoka::DispatchState::NotSent);
    page.wait_until(Expectation::visible("#done"))
        .timeout(QUICK)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_page_that_reloads_while_a_human_fill_clicks_its_field_reports_a_stale_target() {
    let server = server().await;
    let browser = support::browser().await;
    let page = browser
        .new_page(&format!("{}reloads-on-focus", server.url))
        .await
        .unwrap();

    let error = page
        .locator("#field")
        .fill("drill")
        .human()
        .await
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetStale, "{error}");
    assert!(
        error.to_string().contains("document was replaced"),
        "{error}"
    );
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_target_the_page_cannot_scroll_to_is_reported_out_of_view_not_covered() {
    let server = server().await;
    let browser = support::browser().await;
    let page = browser
        .new_page(&format!("{}scroll-locked", server.url))
        .await
        .unwrap();

    let error = page
        .locator("#far")
        .click()
        .timeout(Duration::from_secs(3))
        .await
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::ActionTimeout, "{error}");
    assert!(
        error.to_string().contains("target outside the viewport"),
        "{error}"
    );
}
