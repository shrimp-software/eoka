//! The text matcher (`src/page/text_candidates.js`) against a plain reference,
//! and how much of the page it reads.

use crate::support;
use serde_json::Value;

/// `resolve.js` with `matcher` as its text matcher, callable from a page.
fn resolver(matcher: &str) -> String {
    include_str!("../../src/action/resolve.js")
        .replace("TEXT_CANDIDATES", matcher)
        .replace("AMBIGUOUS", "'ambiguous'")
}

fn current() -> String {
    resolver(include_str!("../../src/page/text_candidates.js"))
}

#[tokio::test]
#[ignore = "requires Chrome; generated documents"]
async fn text_matches_equal_the_plain_reference_on_generated_documents() {
    let browser = support::browser().await;
    let page = browser
        .new_page("data:text/html,<!doctype html><body>")
        .await
        .unwrap();
    let compare = include_str!("text_matching.js");
    let reference = resolver(include_str!("text_matching_reference.js"));
    let current = current();
    let mut matched = 0;
    for seed in 1..=20 {
        let result: Value = page
            .eval(&format!(
                "({compare})({seed}, 50, ({reference}), ({current}))"
            ))
            .await
            .unwrap();
        assert_eq!(result["different"], serde_json::json!([]), "seed {seed}");
        matched += result["matched"].as_u64().unwrap();
    }
    assert!(matched > 2500, "only {matched} queries matched anything");
    browser.close().await.unwrap();
}

/// Text split by an element that is not rendered, and text only its
/// `textContent` has.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn text_matches_across_and_inside_unrendered_parts() {
    let browser = support::browser().await;
    let page = browser
        .new_page(
            "data:text/html,<!doctype html><div><section><ul><li value=3></ul>\
             <button id=split>Add<span hidden> one item</span> to cart</button>\
             <button id=icon><svg width=9 height=9><title>Close</title></svg></button>\
             <button id=silent><span style='display:none'>Menu</span></button>\
             <p id=around>Order <x-host><template shadowrootmode=open><button>Info</button></template></x-host>\
             <span>shipped<b hidden>Order</b></span></p>\
             <p id=upper lang=tr style='text-transform:uppercase'>izmir</p></section></div>",
        )
        .await
        .unwrap();
    for (text, id) in [
        ("Add to cart", "split"),
        ("Close", "icon"),
        ("Menu", "silent"),
        ("Order", "around"),
        ("İZMİR", "upper"),
    ] {
        let found = page
            .locator(format!("text:{text}"))
            .element()
            .await
            .unwrap();
        assert_eq!(
            found.get_attribute("id").await.unwrap().as_deref(),
            Some(id),
            "{text}"
        );
    }
    let long = "a whole paragraph. ".repeat(1_000);
    page.eval::<Value>(&format!(
        "document.body.insertAdjacentHTML('beforeend', '<div><p id=long>{long}</p></div>'); 0"
    ))
    .await
    .unwrap();
    let found = page
        .locator(eoka::LocatorSpec::text(long))
        .element()
        .await
        .unwrap();
    assert_eq!(
        found.get_attribute("id").await.unwrap().as_deref(),
        Some("long")
    );
    browser.close().await.unwrap();
}

/// Each wrapper around the rows holds the whole page's text, so reading them
/// all reads the page once per nesting level.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn a_text_search_does_not_read_the_page_once_per_wrapper() {
    let browser = support::browser().await;
    let page = browser
        .new_page("data:text/html,<!doctype html><body>")
        .await
        .unwrap();
    let current = current();
    let page_reads: Value = page
        .eval(&format!(
            "(() => {{
                const rows = Array.from({{ length: 100 }}, (_, i) => `<div><span>Item</span> <a href=/>Open ${{i}}</a></div>`);
                document.body.innerHTML = '<div>'.repeat(30) + rows.join('') + '<p hidden>Saved</p>' + '</div>'.repeat(30);
                const size = document.body.innerText.length;
                const inner = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'innerText');
                let read = 0;
                Object.defineProperty(HTMLElement.prototype, 'innerText', {{ get() {{
                    const text = inner.get.call(this);
                    read += text.length;
                    return text;
                }} }});
                const search = {current};
                return [['Absent', false], ['Open 50', false], ['Open 50', true], ['Open', true], ['Saved', false]].map(([text, exact]) => {{
                    read = 0;
                    search({{ kind: 'text', text, exact }}, null, null, []);
                    return Math.ceil(read / size);
                }});
            }})()"
        ))
        .await
        .unwrap();
    let page_reads: Vec<u64> = serde_json::from_value(page_reads).unwrap();
    assert!(
        page_reads.iter().all(|reads| *reads <= 6),
        "the page's text was read {page_reads:?} times"
    );
    browser.close().await.unwrap();
}
