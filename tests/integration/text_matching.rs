//! The text matcher (`src/page/text_candidates.js`) against a plain reference,
//! and how much of the page it reads.

use crate::support;
use eoka::{Expectation, LocatorSpec};
use serde_json::Value;

/// `resolve.js` with `matcher` as its text matcher, callable from a page.
fn resolver(matcher: &str) -> String {
    include_str!("../../src/action/resolve.js")
        .replace("TEXT_CANDIDATES", matcher)
        .replace(
            "EXPOSED_NAMES",
            include_str!("../../src/action/exposed_names.js"),
        )
        .replace("ARIA_ROLES", "['button', 'row', 'treeitem']")
        .replace("AMBIGUOUS", "'ambiguous'")
}

pub(crate) fn current() -> String {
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
    let (mut matched, mut wider) = (0, 0);
    for seed in 1..=20 {
        let result: Value = page
            .eval(&format!(
                "({compare})({seed}, 50, ({reference}), ({current}))"
            ))
            .await
            .unwrap();
        assert_eq!(result["different"], serde_json::json!([]), "seed {seed}");
        matched += result["matched"].as_u64().unwrap();
        wider += result["wider"].as_u64().unwrap();
    }
    assert!(matched > 2500, "only {matched} queries matched usual text");
    assert!(wider > 300, "only {wider} queries matched other elements");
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
        .locator(LocatorSpec::text(long))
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
                const found = [['Absent', false], ['Open 50', false], ['Open 50', true], ['Open', true], ['Saved', false]].map(([text, exact]) => {{
                    read = 0;
                    search({{ kind: 'text', text, exact }}, null, null, []);
                    return Math.ceil(read / size);
                }});
                // Outside the usual text elements a miss reads the page at most
                // once, and not at all while a word of the text is nowhere.
                document.body.innerHTML = '<main><section>' + '<x-row>Item <x-cell>Open</x-cell></x-row>'.repeat(100) + '</section></main>';
                const again = document.body.innerText.length;
                return found.concat([['Absent', 0], ['Item Absent', 0], ['Open Item Item', 1]].map(([text, most]) => {{
                    read = 0;
                    search({{ kind: 'text', text, exact: false }}, null, null, []);
                    return read <= most * again ? 0 : 100;
                }}));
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

/// The ids of what `text:` finds, in order.
async fn ids(page: &eoka::Page, text: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for element in page.locator(LocatorSpec::text(text)).all().await.unwrap() {
        ids.push(element.get_attribute("id").await.unwrap().unwrap());
    }
    ids
}

#[tokio::test]
#[ignore = "requires Chrome; local documents"]
async fn text_that_stands_right_in_any_element_is_found() {
    let browser = support::browser().await;
    let page = browser
        .new_page(
            "data:text/html,<!doctype html><body id=body>Bare words<pre id=pre><i>let</i> x = 1</pre>\
             <section id=section>Total: <b>5 USD</b></section><blockquote id=quote>Outer <time id=time>noon</time></blockquote>\
             <x-card id=card>Card text</x-card>\
             <x-lit id=lit><template shadowrootmode=open>Drawn by a component</template></x-lit>\
             <main id=main><article id=one>twice</article><article id=two>twice</article></main>\
             <svg><text id=label><title>tip of it</title>Axis</text></svg>\
             <table id=table><tr id=tr><td>Ann</td><td>30</td></tr></table>\
             <section id=country>Country <select><option>Canada</select></section>\
             <section id=note>Save<script>'Secret one'</script><style>.secret-two{}</style><noscript>Secret three</noscript> changes</section>\
             <section hidden>Secret four</section><section style=visibility:hidden>Secret five</section>\
             <section><p hidden>Secret six</p></section><details><summary>More</summary>Secret seven</details>\
             <template>Secret eight</template><textarea>Secret nine</textarea><canvas>Secret ten</canvas>",
        )
        .await
        .unwrap();
    for (text, found) in [
        ("Bare words", vec!["body"]),
        ("let x", vec!["pre"]),
        ("Total: 5 USD", vec!["section"]),
        ("noon", vec!["time"]),
        ("Outer noon", vec!["quote"]),
        ("Card text", vec!["card"]),
        ("Drawn by a component", vec!["lit"]),
        ("twice", vec!["one", "two"]),
        ("Axis", vec!["label"]),
        ("Save changes", vec!["note"]),
        ("tip of it", vec![]),
        // Text that an element only joins, or that is an option's.
        ("Ann 30", vec![]),
        ("Canada", vec![]),
        ("secret", vec![]),
    ] {
        assert_eq!(ids(&page, text).await, found, "{text}");
    }
    let twice = page.locator("text:twice").state().await;
    let error = twice.err().unwrap();
    assert_eq!(error.code(), eoka::ErrorCode::AmbiguousTarget);
    let scoped = LocatorSpec::text("twice").within("#two");
    assert!(!page.locator(scoped).exists().await.unwrap());

    for (kind, body, text) in [
        (
            "text/plain",
            "build%20started%0Abuild%20passed",
            "build passed",
        ),
        (
            "application/json",
            "%7B%22state%22:%22ready%22%7D",
            "\"ready\"",
        ),
    ] {
        page.goto(format!("data:{kind},{body}")).await.unwrap();
        page.wait_until(Expectation::visible(LocatorSpec::text(text)))
            .await
            .unwrap();
        page.wait_until(Expectation::text_contains("body", text))
            .await
            .unwrap();
        page.wait_until(Expectation::hidden(LocatorSpec::text("failed")))
            .await
            .unwrap();
    }
    browser.close().await.unwrap();
}

/// What matched before keeps matching: a button in an iframe or in a closed
/// shadow root goes before text standing in the page around it, and so does
/// one that the page adds a moment later.
#[tokio::test]
#[ignore = "requires Chrome; local documents"]
async fn usual_elements_go_before_any_other_wherever_they_are() {
    let browser = support::browser().await;
    let page = browser
        .new_page(
            "data:text/html,<!doctype html><body><section>Accept or Decline, then Finish</section><x-shop></x-shop>\
             <iframe srcdoc='<button id=framed>Accept</button>'></iframe><p id=out></p><script>\
             document.querySelector('x-shop').attachShadow({mode:'closed'}).innerHTML = '<button id=closed>Decline</button>'</script>",
        )
        .await
        .unwrap();
    page.wait_until(Expectation::visible("css:#framed"))
        .await
        .unwrap();
    assert_eq!(ids(&page, "Accept").await, ["framed"]);
    assert_eq!(ids(&page, "Decline").await, ["closed"]);

    page.eval(
        "document.querySelector('section').onmousedown = () => out.textContent = 'section'; \
         requestAnimationFrame(() => requestAnimationFrame(() => { \
         const late = document.createElement('button'); late.textContent = 'Finish'; \
         late.onclick = () => out.textContent = 'button'; document.body.append(late); }))",
    )
    .discard()
    .await
    .unwrap();
    page.locator("text:Finish").click().await.unwrap();
    page.wait_until(Expectation::text("#out", "button"))
        .await
        .unwrap();

    // With no such button the element that has the text is pressed.
    page.eval("document.querySelector('section').textContent = 'Only here'")
        .discard()
        .await
        .unwrap();
    page.locator("text:Only here").click().await.unwrap();
    page.wait_until(Expectation::text("#out", "section"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

/// `innerText` around a `<select>` holds every choice, drawn or not.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn choices_that_are_not_drawn_match_no_text() {
    let browser = support::browser().await;
    let tags: Vec<_> = (0..200).map(|i| format!("<option>tag {i}")).collect();
    let tags = tags.concat();
    let page = browser
        .new_page(&format!(
            "data:text/html,<!doctype html><body><p>Trip</p>\
             <label id=city>City <select id=closed><option>Oslo<option selected>Paris<option>Rome</select></label>\
             <div><div id=group><select><optgroup label=North><option>Bergen<option>Malmo</optgroup></select></div></div>\
             <div id=hidden style='height:20px'><select style='display:none'><option>Tunis</select></div>\
             <div id=typed style='height:20px'><input list=l><datalist id=l><option>Kyoto</datalist></div>\
             <div id=around><select id=tags multiple size=4>{tags}</select></div>\
             <div><select id=few size=3><option>Lima<option id=quito>Quito</select></div>"
        ))
        .await
        .unwrap();
    for (text, found) in [
        // The chosen one shows, and so does all of a list box.
        ("Paris", vec!["city"]),
        ("City", vec!["city"]),
        ("Bergen", vec!["group"]),
        ("Quito", vec!["quito"]),
        ("Rome", vec![]),
        ("Oslo", vec![]),
        ("City Oslo", vec![]),
        ("Malmo", vec![]),
        ("Tunis", vec![]),
        ("Kyoto", vec![]),
    ] {
        assert_eq!(ids(&page, text).await, found, "{text}");
    }
    // The whole text of the drop-down itself is still there to wait for.
    page.wait_until(Expectation::text_contains("css:#closed", "Rome"))
        .await
        .unwrap();
    page.wait_until(Expectation::hidden("text:Rome"))
        .await
        .unwrap();

    page.locator("text:tag 151").click().await.unwrap();
    page.wait_until(Expectation::selected("#tags", ["tag 151"]))
        .await
        .unwrap();

    let error = page
        .locator("text:Rome")
        .click()
        .options(
            eoka::ActionOptions::default()
                .with_missing_target(std::time::Duration::from_millis(100)),
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("choice of a drop-down"),
        "{error}"
    );
    page.locator("#closed")
        .select_by_label(["Rome"])
        .await
        .unwrap();
    assert_eq!(ids(&page, "Rome").await, ["city"]);
    browser.close().await.unwrap();
}

/// A drop-down that the page styles as a whole draws its choices once open.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn choices_of_an_open_styled_drop_down_match_and_take_a_click() {
    let browser = support::browser().await;
    let page = browser
        .new_page(
            "data:text/html,<!doctype html><style>select,select::picker(select){appearance:base-select}</style>\
             <div><select id=s><option>Tokyo<option id=osaka>Osaka</select></div>",
        )
        .await
        .unwrap();
    assert!(ids(&page, "Osaka").await.is_empty());
    page.locator("#s").click().await.unwrap();
    page.wait_until(Expectation::visible("text:Osaka"))
        .await
        .unwrap();
    assert_eq!(ids(&page, "Osaka").await, ["osaka"]);
    page.locator("text:Osaka").click().await.unwrap();
    page.wait_until(Expectation::selected("#s", ["Osaka"]))
        .await
        .unwrap();
    browser.close().await.unwrap();
}
