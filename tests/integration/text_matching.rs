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
        .replace(
            "ROLE_NAMES;",
            include_str!("../../src/action/role_names.js"),
        )
        .replace("DRAWN_BY;", include_str!("../../src/action/drawn_by.js"))
        .replace("UNSEEN_TEXT;", include_str!("../../src/action/unseen.js"))
        .replace(
            "SPELLED_IN;",
            include_str!("../../src/action/spelled_in.js"),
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
    let (mut matched, mut wider, mut items, mut labels, mut respelled) = (0, 0, 0, 0, 0);
    // Few documents to a script: a machine short of time may run one ten times
    // slower, and a page that answers nothing for 10s counts as hung.
    for seed in 1..=100 {
        let result: Value = page
            .eval(&format!(
                "({compare})({seed}, 10, ({reference}), ({current}))"
            ))
            .await
            .unwrap();
        assert_eq!(result["different"], serde_json::json!([]), "seed {seed}");
        matched += result["matched"].as_u64().unwrap();
        wider += result["wider"].as_u64().unwrap();
        items += result["items"].as_u64().unwrap();
        labels += result["labels"].as_u64().unwrap();
        respelled += result["respelled"].as_u64().unwrap();
    }
    assert!(matched > 2500, "only {matched} queries matched usual text");
    assert!(wider > 300, "only {wider} queries matched other elements");
    assert!(
        items > 300,
        "only {items} queries matched an item of a list"
    );
    assert!(
        labels > 200,
        "only {labels} queries matched a label of a drawing"
    );
    assert!(
        respelled > 200,
        "only {respelled} queries were for text that CSS changes"
    );
    browser.close().await.unwrap();
}

/// A spinner without words over content that is not shown yet. Its box used to
/// match the hidden text: a click pressed the spinner, and a wait for the text to
/// go never ended.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn hidden_text_in_a_box_that_shows_none_does_not_match() {
    let browser = support::browser().await;
    let page = browser
        .new_page(
            "data:text/html,<!doctype html><div id=box><div id=loader style='height:200px;background:silver'></div>\
             <main id=late hidden><h1 id=title>Welcome back</h1><button id=save>Save</button></main></div>\
             <div id=data><script type=application/json>\"Quarterly\"</script><i>&bull;</i></div>\
             <div><script type=application/json>\"Yearly\"</script></div>\
             <span id=icon><svg width=9 height=9><title>Passed</title></svg></span>\
             <span id=close style=cursor:pointer><i style=display:none>Dismiss</i></span>\
             <label id=toggle><input type=checkbox><i style=display:none>Dark mode</i></label>\
             <p id=out></p><script>onclick = e => out.textContent += e.target.id + ' '</script>",
        )
        .await
        .unwrap();
    for (text, found) in [
        ("Save", vec![]),
        ("Welcome back", vec![]),
        ("Quarterly", vec![]),
        ("Yearly", vec![]),
        // What an icon is called, though it is not drawn as text.
        ("Passed", vec!["icon"]),
        ("Dismiss", vec!["close"]),
        ("Dark mode", vec!["toggle"]),
    ] {
        assert_eq!(ids(&page, text).await, found, "{text}");
    }
    page.wait_until(Expectation::hidden("text:Welcome back"))
        .await
        .unwrap();
    page.eval("late.hidden = false; loader.remove()")
        .discard()
        .await
        .unwrap();
    page.locator("text:Save").click().await.unwrap();
    page.wait_until(Expectation::text("#out", "save"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

/// Marks that set the direction of Hebrew or Arabic are not seen, nor typed.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn direction_marks_do_not_hide_a_text() {
    let browser = support::browser().await;
    let page = browser
        .new_page(
            "data:text/html;charset=utf-8,<!doctype html><button id=order>%E2%81%A7הזמנה%E2%81%A9 %E2%80%8E7%E2%80%8E</button>\
             <pre id=note>مرحبا%E2%80%8F 24</pre><label for=field>שם%E2%80%8F מלא</label><input id=field>",
        )
        .await
        .unwrap();
    assert_eq!(ids(&page, "הזמנה 7").await, ["order"]);
    assert_eq!(ids(&page, "\u{200F}הזמנה\u{200F} 7").await, ["order"]);
    assert_eq!(ids(&page, "مرحبا 24").await, ["note"]);
    page.locator("label:שם מלא").fill("רות").await.unwrap();
    page.wait_until(Expectation::text("#order", "הזמנה 7"))
        .await
        .unwrap();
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
                    search({{ kind: 'text', text, exact }}, null, null);
                    return Math.ceil(read / size);
                }});
                // Nor for each custom element around the items of a list.
                document.body.innerHTML = '<div>' + '<x-wrap>'.repeat(30) + '<x-row><x-cell>Item</x-cell><x-cell>Open</x-cell></x-row>'.repeat(100) + '</x-wrap>'.repeat(30) + '</div>';
                const list = document.body.innerText.length;
                for (const text of ['Absent', 'Open']) {{
                    read = 0;
                    search({{ kind: 'text', text, exact: false }}, null, null);
                    found.push(Math.ceil(read / list));
                }}
                // Outside the usual text elements a miss reads the page at most
                // once, and not at all while a word of the text is nowhere.
                document.body.innerHTML = '<main><section>' + '<x-row>Item <x-cell>Open</x-cell></x-row>'.repeat(100) + '</section></main>';
                const again = document.body.innerText.length;
                return found.concat([['Absent', 0], ['Item Absent', 0], ['Open Item Item', 1]].map(([text, most]) => {{
                    read = 0;
                    search({{ kind: 'text', text, exact: false }}, null, null);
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

/// Listing a large page costs more than the search, and a wait searches on every
/// poll. The list is used again until the page changes, and never after.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn a_large_page_is_listed_once_until_it_changes() {
    let browser = support::browser().await;
    let page = browser
        .new_page("data:text/html,<!doctype html><body>")
        .await
        .unwrap();
    let current = current();
    let looks: Value = page
        .eval(&format!(
            "(() => {{
                document.body.innerHTML = '<p>Item</p>'.repeat(3000) + '<div id=host></div><p class=t id=last></p>';
                const query = Document.prototype.querySelectorAll;
                let listed = 0;
                Document.prototype.querySelectorAll = function (selector) {{
                    listed += selector === '*';
                    return query.call(this, selector);
                }};
                const search = {current};
                const look = (...closed) => {{
                    listed = 0;
                    const found = search({{ kind: 'css', selector: '.t' }}, null, null, ...closed) || [];
                    return [listed, found.map(el => el.id).join(' ')];
                }};
                const looks = [look(), look()];
                const make = id => Object.assign(document.createElement('section'), {{ id, className: 't' }});
                const host = document.getElementById('host');
                const root = host.attachShadow({{ mode: 'open' }});
                looks.push(look());
                root.append(make('inner'));
                looks.push(look());
                const inner = root.firstChild.attachShadow({{ mode: 'closed' }});
                inner.append(make('closed'));
                looks.push(look(), look(inner));
                document.body.prepend(make('first'));
                looks.push(look(), look());
                document.body.append(host);
                looks.push(look());
                document.getElementById('first').remove();
                looks.push(look());
                document.open();
                document.write('<b class=t id=new></b>');
                document.close();
                looks.push(look());
                return looks;
            }})()"
        ))
        .await
        .unwrap();
    assert_eq!(
        looks,
        serde_json::json!([
            [1, "last"],
            [0, "last"],
            [0, "last"],
            [0, "inner last"],
            [0, "inner last"],
            [0, "inner closed last"],
            [1, "first inner last"],
            [0, "first inner last"],
            [1, "first last inner"],
            [1, "last inner"],
            [1, "new"],
        ])
    );
    browser.close().await.unwrap();
}

/// `innerText` costs several times what `textContent` does, which already tells
/// that most buttons, labels and rows of a large page show another text.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn a_search_reads_only_elements_that_may_show_the_text() {
    let browser = support::browser().await;
    let page = browser
        .new_page("data:text/html,<!doctype html><body>")
        .await
        .unwrap();
    let current = current();
    let reads: Value = page
        .eval(&format!(
            "(() => {{
                document.body.innerHTML = '<div><button>Open</button> <label>Name <input></label></div>'.repeat(1000)
                    + '<button id=b>S<i hidden>x</i>end</button><label>Ci<i hidden>x</i>ty <input id=c></label>'
                    + '<button id=t title=Print></button>';
                const inner = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'innerText');
                let read = 0;
                Object.defineProperty(HTMLElement.prototype, 'innerText', {{ get() {{
                    read++;
                    return inner.get.call(this);
                }} }});
                const search = {current};
                return [
                    {{ kind: 'role', role: 'button', name: 'send' }},
                    {{ kind: 'role', role: 'button', name: 'print' }},
                    {{ kind: 'label', text: 'city' }},
                    {{ kind: 'text', text: 'send' }},
                    {{ kind: 'text', text: 'city' }},
                ].map(query => {{
                    read = 0;
                    const found = search(query, null, null) || [];
                    return [found.map(el => el.id || el.localName).join(' '), read < 100 || read];
                }});
            }})()"
        ))
        .await
        .unwrap();
    assert_eq!(
        reads,
        serde_json::json!([
            ["b", true],
            ["t", true],
            ["c", true],
            ["b", true],
            ["label", true],
        ])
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

/// Custom elements are no usual text elements. A list of them used to match as
/// the `<div>` around it, so a click pressed whichever item was in the middle.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn a_text_in_a_list_of_custom_elements_is_its_item() {
    let browser = support::browser().await;
    let page = browser
        .new_page(
            "data:text/html,<!doctype html><style>x-item,x-row,x-panel{display:block}</style>\
             <div id=list><x-item id=canada>Canada</x-item><x-item id=germany>Germany</x-item>\
             <x-item id=east>East Timor</x-item><x-item id=west>West Timor</x-item></div>\
             <div id=table><x-row id=r1><x-cell id=c1>Ann</x-cell><x-cell id=c2>Oslo</x-cell></x-row>\
             <x-row id=r2><x-cell id=c3>Bob</x-cell><x-cell id=c4>Rome</x-cell></x-row></div>\
             <div id=menu><x-item id=m1><x-icon>settings</x-icon><x-label>Settings</x-label></x-item>\
             <x-item id=m2><x-label style=pointer-events:none>Log out</x-label></x-item></div>\
             <div id=popup style=height:200px;width:300px><x-list><x-option id=only>Peru</x-option></x-list></div>\
             <div id=slots><x-tab id=t1><template shadowrootmode=open><i><slot></slot></i></template>Bills</x-tab>\
             <x-tab id=t2><template shadowrootmode=open><i><slot></slot></i></template>Notes</x-tab></div>\
             <p id=out></p><script>onclick = e => out.textContent = e.target.id</script>",
        )
        .await
        .unwrap();
    for (text, found) in [
        ("Germany", vec!["germany"]),
        ("Timor", vec!["east", "west"]),
        ("Rome", vec!["c4"]),
        ("Settings", vec!["m1"]),
        ("Log out", vec!["m2"]),
        ("Peru", vec!["only"]),
        ("Notes", vec!["t2"]),
        // What no single item shows is still what is around them.
        ("Canada Germany", vec!["list"]),
    ] {
        assert_eq!(ids(&page, text).await, found, "{text}");
        let count = page.locator(LocatorSpec::text(text)).count().await;
        assert_eq!(count.unwrap(), found.len(), "{text}");
    }
    for (text, id) in [
        ("Germany", "germany"),
        ("Bob", "c3"),
        ("Peru", "only"),
        ("Bills", "t1"),
    ] {
        page.locator(LocatorSpec::text(text)).click().await.unwrap();
        page.wait_until(Expectation::text("#out", id))
            .await
            .unwrap();
    }
    page.locator(LocatorSpec::text("Canada").within("#list"))
        .click()
        .expect(Expectation::text("#out", "canada"))
        .await
        .unwrap();
    let error = page.locator("text:Timor").state().await.err().unwrap();
    assert_eq!(error.code(), eoka::ErrorCode::AmbiguousTarget);
    browser.close().await.unwrap();
}

/// So are `<article>` and `<section>`.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn a_text_in_a_list_of_articles_is_its_article() {
    let browser = support::browser().await;
    let page = browser
        .new_page(
            "data:text/html,<!doctype html><style>article,section{height:40px}</style>\
             <div id=list><article id=canada>Canada</article><article id=germany><b></b>Germany</article>\
             <article id=france>France</article><article id=peru>Peru</article></div>\
             <div id=steps><section id=one>Pay</section><section id=two>Ship</section>\
             <section id=three>Track</section></div>\
             <div id=news><article id=long>Rain<p id=inner>Rain in Lima</p></article><article>Sun</article></div>\
             <div id=unlike><article>Total</article><section>5 USD</section></div>\
             <p id=out></p><script>onclick = e => out.textContent = e.target.id</script>",
        )
        .await
        .unwrap();
    for (text, found) in [
        ("Germany", "germany"),
        ("Peru", "peru"),
        ("Pay", "one"),
        ("Rain in", "inner"),
        ("Total", "unlike"),
    ] {
        assert_eq!(ids(&page, text).await, [found], "{text}");
    }
    for (text, pressed) in [("Canada", "canada"), ("Track", "three")] {
        page.locator(LocatorSpec::text(text))
            .click()
            .expect(Expectation::text("#out", pressed))
            .await
            .unwrap();
    }
    browser.close().await.unwrap();
}

/// Where a usual element that holds such ones is one thing, it stays the
/// match: it takes the click, and what is read from it is the same.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn a_text_in_the_parts_of_one_thing_is_still_the_whole() {
    let browser = support::browser().await;
    let page = browser
        .new_page(
            "data:text/html,<!doctype html><style>x-list,x-text{display:block}</style>\
             <button id=button><x-icon>search</x-icon><x-label>Search</x-label><x-label>all</x-label></button>\
             <a id=link href=%23><div><x-icon>home</x-icon> Home</div></a>\
             <div id=split><x-part>Total</x-part> <x-value>5 USD</x-value></div>\
             <div id=card style=position:relative><x-title>Berlin</x-title><x-note>in Berlin</x-note>\
             <a href=%23 aria-label=Go style=position:absolute;inset:0></a></div>\
             <div id=own>Pick Lima <x-item>Lima</x-item><x-item>Quito</x-item></div>\
             <div id=wrap><x-text>Alone</x-text></div>\
             <div id=toasts style=height:20px><x-toast></x-toast><x-toast><template shadowrootmode=open>\
             <i style=position:fixed;bottom:0><slot></slot></i></template>Stored</x-toast></div>\
             <div id=stretched style=position:relative><section>Oslo</section><section>in Norway</section>\
             <a href=%23 aria-label=Go style=position:absolute;inset:0></a></div>\
             <style>.after::after{content:'';position:absolute;inset:0}</style>\
             <div id=after style=position:relative><section>Turin</section><section>in Italy</section>\
             <a href=%23 class=after aria-label=Go></a></div>\
             <div id=mixed><x-item>Usual</x-item><x-item><span id=span>Usual text</span></x-item></div>",
        )
        .await
        .unwrap();
    for (text, found) in [
        ("Search", "button"),
        ("Home", "link"),
        ("Total", "split"),
        ("Total 5 USD", "split"),
        ("Berlin", "card"),
        ("Lima", "own"),
        ("Alone", "wrap"),
        ("Stored", "toasts"),
        ("Oslo", "stretched"),
        ("Turin", "after"),
        ("Usual", "span"),
    ] {
        assert_eq!(ids(&page, text).await, [found], "{text}");
    }
    page.wait_until(Expectation::visible("text:Stored"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

/// A styled drop-down hides the `<select>` it stands for, whose options have
/// the same names as its own.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn options_of_a_hidden_select_have_no_role() {
    let browser = support::browser().await;
    let page = browser
        .new_page(
            "data:text/html,<!doctype html><select id=speed style=display:none><option>Slow<option>Fast</select>\
             <ul role=listbox><li role=option id=slow>Slow<li role=option id=fast>Fast</ul>\
             <select id=shown><option>Red<optgroup label=Cool><option id=blue>Blue</optgroup></select>\
             <select id=tucked aria-hidden=true style='position:absolute;width:1px;height:1px;clip:rect(0,0,0,0)'>\
             <option>Slow<option>Fast</select><input list=towns><datalist id=towns><option id=oslo>Oslo</datalist>\
             <p id=out></p><script>fast.onclick = () => out.textContent = 'fast'</script>",
        )
        .await
        .unwrap();
    page.locator("role:option:Fast")
        .click()
        .expect(Expectation::text("#out", "fast"))
        .await
        .unwrap();
    for (locator, id) in [("role:option:Blue", "blue"), ("role:option:Oslo", "oslo")] {
        let found = page.locator(locator).element().await.unwrap();
        let found = found.get_attribute("id").await.unwrap();
        assert_eq!(found.as_deref(), Some(id), "{locator}");
    }
    assert_eq!(page.locator("role:option").count().await.unwrap(), 5);
    assert_eq!(page.locator("role:group:Cool").count().await.unwrap(), 1);
    page.locator("#tucked")
        .select_by_label(["Fast"])
        .await
        .unwrap();
    page.wait_until(Expectation::selected("#tucked", ["Fast"]))
        .await
        .unwrap();
    page.eval("shown.style.visibility = 'hidden'")
        .discard()
        .await
        .unwrap();
    assert!(!page.locator("role:option:Blue").exists().await.unwrap());
    browser.close().await.unwrap();
}

/// A label of a chart or diagram used to match as the `<div>` around the drawing,
/// so a click pressed whatever was in its middle and reported Ok.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn a_text_on_a_drawing_is_its_label() {
    let browser = support::browser().await;
    let page = browser
        .new_page(
            "data:text/html,<!doctype html><style>svg{display:block}</style>\
             <div id=chart><svg width=600 height=200><text id=reset x=500 y=20>Reset zoom</text>\
             <g><text id=a1 x=20 y=40>Alpha</text></g><text id=a2 x=20 y=180>Alpha</text>\
             <text id=outline x=300 y=40 stroke=white>Oslo</text><text id=oslo x=300 y=40>Oslo</text>\
             <text id=faint x=300 y=80 opacity=0>Gamma</text><text id=gamma x=400 y=80>Gamma</text>\
             <text id=lines x=20 y=100><tspan id=sum x=20>Sum </tspan><tspan x=20 dy=40>total</tspan></text>\
             <text id=gone x=20 y=120 visibility=hidden>Old</text></svg></div>\
             <div id=ring style=width:100px><svg width=100 height=100><text x=30 y=55>75 pct</text></svg></div>\
             <div id=entry style=width:300px><svg width=60 height=20 style=pointer-events:none><text x=0 y=15>New</text></svg></div>\
             <div><svg width=300 height=40 style=pointer-events:none><g style=pointer-events:all><text id=lit x=0 y=20>Sun</text></g></svg></div>\
             <a id=link href=%23 style=display:block;width:300px><svg width=60 height=20><text x=0 y=15>Home</text></svg></a>\
             <div id=mixed><svg width=300 height=40><text x=0 y=20>Beta</text></svg><span id=tip>Beta</span></div>\
             <p id=out></p><script>onclick = e => out.textContent = e.target.id</script>",
        )
        .await
        .unwrap();
    for (text, found) in [
        ("Reset zoom", vec!["reset"]),
        ("Alpha", vec!["a1", "a2"]),
        // Drawn twice in one place, and beside one that is transparent.
        ("Oslo", vec!["oslo"]),
        ("Gamma", vec!["gamma"]),
        ("Sum total", vec!["lines"]),
        ("Old", vec![]),
        // The box takes the press where its middle is the label, and where the
        // drawing leaves the pointer to it.
        ("75 pct", vec!["ring"]),
        ("New", vec!["entry"]),
        ("Sun", vec!["lit"]),
        ("Home", vec!["link"]),
        // As before, an HTML element with the text goes before a drawing.
        ("Beta", vec!["tip"]),
    ] {
        assert_eq!(ids(&page, text).await, found, "{text}");
    }
    page.locator("text:Reset zoom").click().await.unwrap();
    page.wait_until(Expectation::text("#out", "reset"))
        .await
        .unwrap();

    // Its middle is between its lines.
    page.locator("text:Sum total").click().await.unwrap();
    page.wait_until(Expectation::text("#out", "sum"))
        .await
        .unwrap();

    // A press on one of several labels has to say which. Anything else finds the
    // text as before, however often the drawing shows it.
    let several = page.locator("text:Alpha");
    let error = several.click().await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::AmbiguousTarget, "{error}");
    several.clone().nth(1).click().await.unwrap();
    page.wait_until(Expectation::text("#out", "a2"))
        .await
        .unwrap();
    page.wait_until(Expectation::visible("text:Alpha"))
        .await
        .unwrap();
    page.wait_until(Expectation::text_contains("text:Alpha", "Reset zoom"))
        .await
        .unwrap();
    page.wait_until(Expectation::visible(LocatorSpec::text("Alpha").nth(1)))
        .await
        .unwrap();
    assert!(several.state().await.unwrap().unwrap().visible);
    assert_eq!(several.locator("svg").count().await.unwrap(), 1);
    several.scroll_into_view().await.unwrap();
    page.eval("setTimeout(() => { a1.remove(); a2.remove() }, 100)")
        .discard()
        .await
        .unwrap();
    page.wait_until(Expectation::hidden("text:Alpha"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

/// `text-transform: uppercase` shows other letters than the page has: "SS" for
/// "ß", "İ" for the "i" of a Turkish page, no Greek accents. Such a text was not
/// found by its spelling, and an exact one never was unless given in capitals.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn text_in_css_capitals_is_found_as_the_page_spells_it() {
    let browser = support::browser().await;
    let page = browser
        .new_page(
            "data:text/html;charset=utf-8,<!doctype html><style>.up{text-transform:uppercase}</style>\
             <button id=close class=up><span>Schließen</span></button><p id=note>Not a button</p>\
             <div lang=tr><button id=login class=up>Giriş Yap</button></div>\
             <div lang=el><a id=link class=up href=%23>Σύνδεση</a></div>\
             <button id=enter class=up><i>Sign</i> in</button><p id=hint class=up>Sign in to go on</p>\
             <section id=mixed><b class=up>Straße</b> 7</section><b hidden class=up>Maße</b>\
             <div id=box><p class=up>Grüße</p><p class=up hidden>Füße</p></div>\
             <label class=up for=field>Größe</label><input id=field>\
             <span id=size class=up>Fußweg</span><input id=named aria-labelledby=size>\
             <p id=out></p><script>onclick = e => out.textContent += (e.target.closest('[id]') || {}).id + ' '</script>",
        )
        .await
        .unwrap();
    for (text, found) in [
        ("Schließen", vec!["close"]),
        ("SCHLIESSEN", vec!["close"]),
        ("Giriş Yap", vec!["login"]),
        ("Σύνδεση", vec!["link"]),
        ("Straße 7", vec!["mixed"]),
        ("Maße", vec![]),
        ("Straßen", vec![]),
    ] {
        assert_eq!(ids(&page, text).await, found, "{text}");
    }
    let exact = |text: &str| {
        LocatorSpec::new(eoka::LocatorQuery::Text {
            text: text.into(),
            matching: eoka::TextMatch::Exact,
        })
    };
    page.locator(exact("Sign in")).click().await.unwrap();
    page.locator("text:Schließen").click().await.unwrap();
    page.wait_until(Expectation::text("#out", "enter close"))
        .await
        .unwrap();
    page.locator("label:Größe").fill("42").await.unwrap();
    page.wait_until(Expectation::value("#field", "42"))
        .await
        .unwrap();
    page.locator("label:Fußweg").fill("7").await.unwrap();
    page.wait_until(Expectation::value("#named", "7"))
        .await
        .unwrap();

    let short = std::time::Duration::from_millis(300);
    for (expectation, holds) in [
        (Expectation::text("#enter", "Sign in"), true),
        (Expectation::text("#enter", "SIGN IN"), true),
        (Expectation::text("#hint", "Sign in"), false),
        (Expectation::text_contains("#hint", "Sign in"), true),
        (Expectation::text_contains("#hint", "sign in"), false),
        (Expectation::text("#login", "Giriş Yap"), true),
        (Expectation::text("#box", "Grüße"), true),
        (Expectation::text_contains("#box", "Füße"), false),
        (Expectation::text_contains("#mixed", "Straße 7"), true),
        // Nothing here is shown in other letters.
        (Expectation::text("#note", "NOT A BUTTON"), false),
    ] {
        let wait = page.wait_until(expectation.clone());
        let held = if holds {
            wait.await
        } else {
            wait.timeout(short).await
        };
        assert_eq!(held.is_ok(), holds, "{expectation:?}: {held:?}");
    }
    browser.close().await.unwrap();
}
