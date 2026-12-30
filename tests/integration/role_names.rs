//! Role locators by the name Chrome's accessibility tree gives a control.

use crate::support;
use eoka::{Expectation, LocatorSpec, Page};
use serde_json::{json, Value};

/// The ids of what `locator` matches, space separated.
async fn ids(page: &Page, locator: impl Into<LocatorSpec>) -> String {
    let mut ids = Vec::new();
    for element in page.locator(locator).all().await.unwrap() {
        ids.push(element.get_attribute("id").await.unwrap().unwrap());
    }
    ids.join(" ")
}

async fn show(page: &Page, html: &str) {
    page.eval::<Value>(&format!(
        "(document.open(), document.write({}), document.close(), 0)",
        json!(format!("<!doctype html><body>{html}"))
    ))
    .await
    .unwrap();
}

/// Role, name, the ids found and the page.
const CASES: &[(&str, &str, &str, &str)] = &[
    ("button", "Search", "a", "<button id=a><img alt=Search></button>"),
    ("link", "Acme Shop", "a", "<a id=a href=/><img alt=Acme> Shop</a>"),
    ("link", "Home", "a", "<a id=a href=/><picture><img title=Home></picture></a>"),
    ("button", "Delete", "a", "<button id=a><span aria-label=Delete>x</span></button>"),
    (
        "button",
        "Trash",
        "a",
        "<p id=t>Trash</p><button id=a><i role=img aria-labelledby=t></i></button>",
    ),
    (
        "button",
        "Add item",
        "a",
        "<style>#a::before{content:'Add '}</style><button id=a>item</button>",
    ),
    (
        "button",
        "Favourite",
        "a",
        "<style>#a::before{content:'*' / 'Favourite'}</style><button id=a></button>",
    ),
    (
        "button",
        "Dyn",
        "a",
        "<style>@media all{#a::after{content:attr(data-l)}}</style><button id=a data-l=Dyn></button>",
    ),
    (
        "button",
        "Save now",
        "a",
        "<button id=a>Save <span aria-hidden=true>x</span>now</button>",
    ),
    ("radio", "Visa", "a", "<label for=a><img alt=Visa></label><input type=radio id=a>"),
    (
        "checkbox",
        "Flash 3 times",
        "a",
        "<label><input id=a type=checkbox> Flash <input value=3> times</label>",
    ),
    (
        "button",
        "Mail",
        "a",
        "<x-b id=a role=button><template shadowrootmode=open><slot></slot></template><img alt=Mail></x-b>",
    ),
    // Values of `role` that Chrome does not take.
    ("button", "Go", "a", "<button id=a role=xyz>Go</button>"),
    ("button", "Go", "a", "<div id=a role='xyz button'>Go</div>"),
    ("button", "Go", "a", "<button id=a role=none>Go</button>"),
    // What the plain search finds stays the only match.
    ("button", "Save", "b", "<button id=a><img alt=Save></button><button id=b>Save</button>"),
    ("button", "Go", "b", "<button id=a role=xyz>Go</button><button id=b>Go</button>"),
    // Inert controls answer only when no other does.
    ("button", "Save", "a", "<div inert><button id=b>Save</button></div><button id=a>Save</button>"),
    (
        "button",
        "Save",
        "a",
        "<div inert><button id=b>Save</button></div><button id=a><img alt=Save></button>",
    ),
    ("button", "Save", "b", "<div inert><button id=b>Save</button></div>"),
];

#[tokio::test]
#[ignore = "requires Chrome; local documents"]
async fn role_locators_find_controls_by_their_exposed_name() {
    let browser = support::browser().await;
    let page = browser.new_page("about:blank").await.unwrap();
    // A page of many elements is searched another way, with the same result.
    let filler = "<p>x</p>".repeat(2_100);
    for (role, name, expected, html) in CASES {
        for more in ["", filler.as_str()] {
            show(&page, &format!("{html}{more}")).await;
            let found = ids(&page, LocatorSpec::role_named(*role, *name)).await;
            assert_eq!(
                found,
                *expected,
                "{role}:{name} with {} more: {html}",
                more.len()
            );
            let missing = LocatorSpec::role_named(*role, format!("{name} absent"));
            assert_eq!(ids(&page, missing).await, "", "{html}");
        }
    }
    show(
        &page,
        "<button onclick='document.title=\"clicked\"'><img alt=Search></button>",
    )
    .await;
    page.locator("role:button:Search").click().await.unwrap();
    assert_eq!(page.title().await.unwrap(), "clicked");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local documents"]
async fn role_locators_skip_what_a_modal_dialog_makes_inert() {
    let browser = support::browser().await;
    let page = browser.new_page("about:blank").await.unwrap();
    let dialog = "<h1 id=h>Orders</h1><button id=b>Delete</button>\
        <dialog id=d><button id=a>Delete</button><dialog id=e><button id=c>Delete</button></dialog></dialog>";
    show(&page, dialog).await;
    let delete = "role:button:Delete";
    assert_eq!(ids(&page, delete).await, "b");
    page.eval::<Value>("(d.showModal(), 0)").await.unwrap();
    assert_eq!(ids(&page, delete).await, "a");
    page.eval::<Value>("(e.showModal(), 0)").await.unwrap();
    assert_eq!(ids(&page, delete).await, "c");
    // Nothing else has this name, so it is still found.
    assert_eq!(ids(&page, "role:heading:Orders").await, "h");
    // Slotted into the dialog of a web component.
    show(
        &page,
        "<x-m id=m><button id=a><img alt=Delete></button></x-m><button id=b><img alt=Delete></button>",
    )
    .await;
    page.eval::<Value>(
        "(() => { const root = m.attachShadow({ mode: 'open' });
            root.innerHTML = '<dialog><slot></slot></dialog>';
            root.firstChild.showModal(); return 0 })()",
    )
    .await
    .unwrap();
    assert_eq!(ids(&page, delete).await, "a");
    browser.close().await.unwrap();
}

/// The plain search goes through every frame and closed shadow root before
/// the full names are looked at anywhere.
#[tokio::test]
#[ignore = "requires Chrome; local documents"]
async fn exposed_names_reach_frames_and_closed_shadow_roots() {
    let browser = support::browser().await;
    let page = browser.new_page("about:blank").await.unwrap();
    let frame = |inner: &str| {
        format!("<button id=t><img alt=Pay></button><iframe srcdoc='{inner}'></iframe>")
    };
    for (inner, locator, expected) in [
        ("<button id=f>Pay</button>", "role:button:Pay", "f"),
        (
            "<button id=f><img alt=Ship></button>",
            "role:button:Ship",
            "f",
        ),
        ("<button id=f>Other</button>", "role:button:Pay", "t"),
    ] {
        show(&page, &frame(inner)).await;
        page.wait_until(Expectation::visible("#f")).await.unwrap();
        assert_eq!(ids(&page, locator).await, expected, "{inner}");
    }
    show(&page, "").await;
    page.eval::<Value>(
        "(() => { const host = document.createElement('x-d'); document.body.append(host);
            host.attachShadow({ mode: 'closed' }).innerHTML = '<button id=s><img alt=Star></button>'; return 0 })()",
    )
    .await
    .unwrap();
    // On a slow machine a look may still go by the closed roots of up to half a
    // second ago.
    page.wait_until(Expectation::visible("role:button:Star"))
        .await
        .unwrap();
    assert_eq!(ids(&page, "role:button:Star").await, "s");
    browser.close().await.unwrap();
}

/// How often one look asks for an element's style, on pages of 3,000 rows and
/// of 200 tree items inside each other.
#[tokio::test]
#[ignore = "requires Chrome; local document"]
async fn a_role_search_reads_each_element_once_and_most_not_at_all() {
    let browser = support::browser().await;
    let page = browser.new_page("about:blank").await.unwrap();
    let search = crate::text_matching::current();
    let rows = "<tr><td>Ann<td><img alt=Edit>".repeat(3_000);
    let items = "<div role=treeitem><span>Item</span>".repeat(200);
    for (html, role, name, found, most) in [
        // Found by its text: no style beyond the match's own.
        (
            format!("<table>{rows}<tr><td>Zed</table>"),
            "row",
            "Zed",
            json!(1),
            1,
        ),
        // While it is nowhere, waiting for it reads none.
        (
            format!("<table>{rows}</table>"),
            "row",
            "Zed",
            json!(null),
            0,
        ),
        (
            format!("<table>{rows}<tr><td><img alt=Zed></table>"),
            "row",
            "Zed",
            json!(true),
            10,
        ),
        // Each of the 400 elements is asked three times: itself and what may
        // stand before and after it.
        (items, "treeitem", "Zed", json!(null), 1_300),
    ] {
        show(&page, &html).await;
        let result: Value = page
            .eval(&format!(
                "(() => {{
                    const original = window.getComputedStyle;
                    let styles = 0;
                    window.getComputedStyle = (...args) => {{ styles++; return original.apply(window, args); }};
                    const found = ({search})({{ kind: 'role', role: '{role}', name: '{name}', exact: false }}, null, null, []);
                    window.getComputedStyle = original;
                    return {{ styles, found: Array.isArray(found) ? found.length : found }};
                }})()"
            ))
            .await
            .unwrap();
        assert_eq!(result["found"], found, "{role}:{name}");
        assert!(
            result["styles"].as_u64().unwrap() <= most,
            "{role}:{name}: {result}, most {most}"
        );
    }
    browser.close().await.unwrap();
}
