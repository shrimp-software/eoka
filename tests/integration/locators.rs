use crate::support;

use eoka::{ActionOptions, Expectation, LocatorQuery, LocatorSpec};

fn expect_text(selector: &str, value: &str) -> ActionOptions {
    ActionOptions::expecting(Expectation::text(selector, value))
        .with_timeout(std::time::Duration::from_secs(20))
}

async fn value(page: &eoka::Page, selector: &str) -> String {
    page.locator(selector)
        .element()
        .await
        .unwrap()
        .value()
        .await
        .unwrap()
}

const ROLES: &str = r##"<nav><a href="#home">Home</a><a href="#docs">Docs</a></nav>
<button onclick="document.querySelector('#out').textContent='saved'">Save draft</button>
<button style="display:none">Save draft</button>
<div aria-hidden="true"><button>Save draft</button></div>
<div role="button" tabindex="0" onclick="document.querySelector('#out').textContent='custom'">Custom</div>
<input type="checkbox" id="remember" onclick="document.querySelector('#out').textContent='checked'"><label for="remember">Remember me</label>
<input type="submit" value="Send">
<input id="q" aria-label="Search the site">
<h2>Results</h2><img src="data:," alt="Logo">
<p id="out">pending</p>"##;

#[tokio::test]
#[ignore = "requires Chrome; local locator fixture"]
async fn role_locators_match_implicit_roles_and_accessible_names() {
    let server = support::HttpFixture::html(ROLES).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();

    // The hidden and aria-hidden copies are not exposed, so this is unique.
    page.locator(LocatorSpec::role_named("button", "save"))
        .click()
        .options(expect_text("#out", "saved"))
        .strict()
        .await
        .unwrap();
    page.locator(LocatorSpec::role_named("button", "custom"))
        .click()
        .options(expect_text("#out", "custom"))
        .strict()
        .await
        .unwrap();
    page.locator(LocatorSpec::role_named("checkbox", "Remember"))
        .click()
        .options(expect_text("#out", "checked"))
        .strict()
        .await
        .unwrap();
    page.locator(LocatorSpec::role_named("textbox", "search the"))
        .fill("eoka")
        .strict()
        .await
        .unwrap();
    assert_eq!(value(&page, "#q").await, "eoka");

    let count = |spec: LocatorSpec| {
        let page = page.clone();
        async move { page.locator(spec).count().await.unwrap() }
    };
    assert_eq!(count(LocatorSpec::role("link")).await, 2);
    assert_eq!(count(LocatorSpec::role_named("link", "docs")).await, 1);
    assert_eq!(count(LocatorSpec::role("navigation")).await, 1);
    assert_eq!(count(LocatorSpec::role_named("button", "send")).await, 1);
    assert_eq!(
        count(LocatorSpec::role_named("heading", "results")).await,
        1
    );
    assert_eq!(count(LocatorSpec::role_named("img", "logo")).await, 1);
    // Three buttons are exposed: Save draft, Custom and Send.
    assert_eq!(count(LocatorSpec::role("button")).await, 3);
    let exact = |name: &str| {
        LocatorSpec::new(LocatorQuery::Role {
            role: "button".into(),
            name: Some(name.into()),
            matching: eoka::TextMatch::Exact,
        })
    };
    assert_eq!(count(exact("Save draft")).await, 1);
    assert_eq!(count(exact("save draft")).await, 0);
    assert_eq!(count(exact("Save")).await, 0);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local locator fixture"]
async fn label_locators_find_controls_by_label_text() {
    let server = support::HttpFixture::html(
        r#"<label for="email">Email address</label><input id="email">
<label>Password <input id="pw" type="password"></label>
<span id="city-label">City of residence</span><input id="city" aria-labelledby="city-label">
<textarea id="note" aria-label="Note to seller"></textarea>
<input type="hidden" aria-label="Email hidden">"#,
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    for (label, selector, text) in [
        ("email", "#email", "a@b.c"),
        ("password", "#pw", "hunter2"),
        ("city of", "#city", "Lisbon"),
        ("note", "#note", "thanks"),
    ] {
        page.locator(LocatorSpec::label(label))
            .fill(text)
            .strict()
            .await
            .unwrap();
        assert_eq!(value(&page, selector).await, text, "label {label}");
    }
    let exact = LocatorSpec::new(LocatorQuery::Label {
        text: "Email".into(),
        matching: eoka::TextMatch::Exact,
    });
    assert_eq!(page.locator(exact).count().await.unwrap(), 0);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local locator fixture"]
async fn locators_and_finders_reach_into_open_shadow_roots() {
    let server = support::HttpFixture::html(
        r#"<ul><li>one</li><x-list></x-list><li>four</li></ul>
<x-card></x-card>
<p id="out">pending</p>
<script>
customElements.define('x-list', class extends HTMLElement { connectedCallback() {
  this.attachShadow({mode: 'open'}).innerHTML = '<li>two</li><li>three</li>';
}});
customElements.define('x-inner', class extends HTMLElement { connectedCallback() {
  this.attachShadow({mode: 'open'}).innerHTML = '<button id="deep" onclick="document.querySelector(\'#out\').textContent=\'deep\'">Deep action</button>';
}});
customElements.define('x-card', class extends HTMLElement { connectedCallback() {
  const root = this.attachShadow({mode: 'open'});
  root.innerHTML = '<label for="n">Nickname</label><input id="n"><x-inner></x-inner>';
}});
</script>"#,
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();

    // Composed order: the shadow items follow their host.
    let items = page.locator("li").all().await.unwrap();
    let mut texts = Vec::new();
    for item in &items {
        texts.push(item.text().await.unwrap());
    }
    assert_eq!(texts, ["one", "two", "three", "four"]);

    page.locator("#deep")
        .click()
        .options(expect_text("#out", "deep"))
        .strict()
        .await
        .unwrap();
    page.locator(eoka::LocatorSpec::text("Deep action"))
        .element()
        .await
        .unwrap();
    assert_eq!(
        page.locator(LocatorSpec::role_named("button", "deep"))
            .count()
            .await
            .unwrap(),
        1
    );
    page.locator(LocatorSpec::label("nickname"))
        .fill("shrimp")
        .strict()
        .await
        .unwrap();
    let nickname = page.locator(LocatorSpec::label("nickname")).first();
    assert!(nickname.state().await.unwrap().is_some());
    browser.close().await.unwrap();
}

/// Web components as Shoelace and Ionic build them, whose controls show the
/// host's own text through a `<slot>`, in shadow roots of mode `MODE`.
const COMPONENTS: &str = r#"<p id="out">pending</p>
<div><x-button>Create</x-button></div>
<x-button><b>Bold</b> move</x-button>
<x-fab>Compose</x-fab>
<x-check>I accept the terms</x-check>
<x-own role="button">Log out</x-own>
<x-button style="position:relative;display:inline-block">Covered<i slot="over" style="position:absolute;inset:0;background:#fff"></i></x-button>
<script>
const define = (name, html) => customElements.define(name, class extends HTMLElement { connectedCallback() {
  const root = this.attachShadow({mode: 'MODE'});
  root.innerHTML = html;
  const control = root.querySelector('button,input');
  if (control) control.addEventListener(control.type === 'checkbox' ? 'change' : 'click', () => {
    let host = this;
    while (host.getRootNode().host) host = host.getRootNode().host;
    document.querySelector('#out').textContent = host.textContent;
  });
}});
define('x-button', '<style>button{padding:0;border:0}span{display:inline-block;padding:0}</style><button><span><slot></slot></span></button><slot name="over"></slot>');
define('x-fab', '<x-button><slot></slot></x-button>');
define('x-check', '<label><input type="checkbox"><span><slot></slot></span></label>');
define('x-own', '<button><slot></slot></button>');
</script>"#;

#[tokio::test]
#[ignore = "requires Chrome; local locator fixture"]
async fn web_component_controls_are_named_and_pressed_by_their_slotted_text() {
    let browser = support::browser().await;
    for mode in ["open", "closed"] {
        let html = COMPONENTS.replace("MODE", mode);
        let server = support::HttpFixture::start(move |_| {
            let response = support::Response::html(&html);
            async move { response }
        })
        .await;
        let page = browser.new_page(&server.url).await.unwrap();
        for (locator, text) in [
            ("role:button:Create", "Create"),
            ("role:button:Bold move", "Bold move"),
            ("role:button:Compose", "Compose"),
            ("role:checkbox:I accept the terms", "I accept the terms"),
            ("role:button:Log out", "Log out"),
            ("text:Create", "Create"),
            ("text:Compose", "Compose"),
            ("text:Bold", "Bold move"),
            ("text:I accept the terms", "I accept the terms"),
            ("text:Log out", "Log out"),
        ] {
            // Closed roots are searched only when nothing else matches, and
            // the <div> around this one does.
            if mode == "closed" && locator == "text:Create" {
                continue;
            }
            page.eval("document.querySelector('#out').textContent='pending'")
                .discard()
                .await
                .unwrap();
            page.locator(locator)
                .click()
                .options(expect_text("#out", text))
                .strict()
                .await
                .unwrap_or_else(|error| panic!("{locator}, {mode}: {error}"));
        }
        // The host keeps the name it had: it is found, not its inner button.
        for locator in ["role:button:Log out", "text:Log out"] {
            let own = page.locator(locator).element().await.unwrap();
            assert_eq!(own.tag_name().await.unwrap(), "x-own", "{locator}, {mode}");
        }
        let error = page
            .locator("role:button:Covered")
            .click()
            .timeout(std::time::Duration::from_millis(700))
            .await
            .unwrap_err();
        assert_eq!(error.code(), eoka::ErrorCode::ActionTimeout, "{error}");
    }
    browser.close().await.unwrap();
}

const MISSING: &str = r#"<input placeholder="Search products">
<button id="go" onclick="document.querySelector('#out').textContent='waiting';setTimeout(()=>{const b=document.createElement('button');b.textContent='Late result';b.onclick=()=>document.querySelector('#out').textContent='late';document.body.append(b)},1500)">Go</button>
<p id="out">pending</p>"#;

#[tokio::test]
#[ignore = "requires Chrome; local locator fixture"]
async fn missing_target_fails_fast_with_similar_locators_but_late_ones_resolve() {
    let server = support::HttpFixture::html(MISSING).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();

    let started = std::time::Instant::now();
    let error = page
        .locator("placeholder:Search".parse::<LocatorSpec>().unwrap())
        .fill("x")
        .options(ActionOptions::default().with_missing_target(std::time::Duration::from_secs(1)))
        .strict()
        .await
        .unwrap_err();
    let elapsed = started.elapsed();
    assert_eq!(error.code(), eoka::ErrorCode::TargetUnavailable, "{error}");
    assert!(elapsed < std::time::Duration::from_secs(5), "{elapsed:?}");
    let message = error.to_string();
    assert!(
        message.contains("placeholder:Search matched nothing after 1s"),
        "{message}"
    );
    assert!(
        message.contains("similar: placeholder:Search products"),
        "{message}"
    );

    // An element that appears 1.5s later is still found within the default wait.
    page.locator("#go")
        .click()
        .options(expect_text("#out", "waiting"))
        .strict()
        .await
        .unwrap();
    page.locator(LocatorSpec::text("Late result"))
        .click()
        .options(expect_text("#out", "late"))
        .strict()
        .await
        .unwrap();
}

/// A page with a same-origin iframe, a cross-site (out-of-process) iframe and
/// a closed shadow root, each holding a control only it has.
async fn reach_fixture() -> support::HttpFixture {
    support::HttpFixture::start(|request| async move {
        support::Response::html(match request.target.as_str() {
            "/same" => r#"<button onclick="this.textContent='Claimed!'">Claim coupon</button><label>Promo <input id="promo"></label>"#,
            "/remote" => r#"<button onclick="this.textContent='Subscribed!'">Subscribe now</button>"#,
            _ => r#"<p id="out">pending</p><x-shop></x-shop>
<iframe id="same" src="/same"></iframe>
<iframe id="remote"></iframe>
<script>
document.querySelector('#remote').src = location.href.replace('a.test', 'b.test') + 'remote';
customElements.define('x-shop', class extends HTMLElement { connectedCallback() {
  const root = this.attachShadow({mode: 'closed'});
  root.innerHTML = '<button>Shadow buy</button>';
  root.querySelector('button').onclick = () => { document.querySelector('#out').textContent = 'bought'; };
}});
</script>"#,
        })
    })
    .await
}

#[tokio::test]
#[ignore = "requires Chrome; local locator fixture"]
async fn locators_and_expectations_reach_frames_and_closed_shadow_roots() {
    let server = reach_fixture().await;
    let browser = support::site_isolated_browser().await;
    let url = format!("http://a.test:{}/", server.port());
    let page = browser.new_page(&url).await.unwrap();
    let visible = |spec: &str| {
        ActionOptions::expecting(Expectation::visible(spec))
            .with_timeout(std::time::Duration::from_secs(5))
    };

    // Inside the closed shadow root of the top document.
    page.locator(LocatorSpec::text("Shadow buy"))
        .click()
        .options(expect_text("#out", "bought"))
        .strict()
        .await
        .unwrap();
    assert_eq!(
        page.locator(LocatorSpec::role_named("button", "shadow buy"))
            .count()
            .await
            .unwrap(),
        1
    );

    // Inside the same-origin frame, verified by a text expectation that
    // also has to look in the frame.
    page.locator(LocatorSpec::text("Claim coupon"))
        .click()
        .options(visible("text:Claimed!"))
        .strict()
        .await
        .unwrap();
    page.locator(LocatorSpec::label("Promo"))
        .fill("SAVE10")
        .strict()
        .await
        .unwrap();
    let promo = page.locator("#promo").all().await.unwrap();
    assert_eq!(promo.len(), 1);
    assert_eq!(promo[0].value().await.unwrap(), "SAVE10");

    // Inside the out-of-process frame.
    page.locator(LocatorSpec::role_named("button", "Subscribe"))
        .click()
        .options(visible("text:Subscribed!"))
        .strict()
        .await
        .unwrap();
    let subscribed = page
        .locator(eoka::LocatorSpec::text("Subscribed!"))
        .element()
        .await
        .unwrap();
    assert!(subscribed.is_visible().await.unwrap());
    assert!(subscribed.bounding_box().await.unwrap().is_some());
    assert!(subscribed
        .outer_html()
        .await
        .unwrap()
        .contains("Subscribed!"));

    // A match in the top document still wins, and a miss everywhere is a miss.
    assert_eq!(
        page.locator(LocatorSpec::text("bought"))
            .count()
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        page.locator(LocatorSpec::text("nowhere at all"))
            .count()
            .await
            .unwrap(),
        0
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local locator fixture"]
async fn the_first_matching_frame_in_tree_order_answers_alone() {
    // 40 frames, every fourth cross-site and every fifth with a nested frame.
    let server = support::HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        let name = request.target.trim_start_matches('/');
        let frame = |n: u32| {
            let host = if n % 4 == 3 { format!("s{n}") } else { "a".into() };
            format!("<iframe src='http://{host}.test:{port}/{n}'></iframe>")
        };
        support::Response::html(&if name.is_empty() {
            (0..40).map(frame).collect()
        } else {
            let nested = match name.parse::<u32>() {
                Ok(n) if n % 5 == 0 => format!("<iframe src='/n{n}'></iframe>"),
                _ => String::new(),
            };
            // A closed root in frame 13 comes before the open match in 14.
            let extra = match name {
                "13" => "<div id=host></div><script>host.attachShadow({mode:'closed'}).innerHTML='<i class=late>13</i>'</script>",
                "14" => "<i class=late>14</i>",
                "9" => "<b class=twice>one</b><b class=twice>two</b>",
                "30" => "<b class=twice>30</b>",
                _ => "",
            };
            format!("<p class=all>{name}</p>{extra}{nested}<u class='f{name}'>{name}</u>")
        })
    })
    .await;
    let browser = support::site_isolated_browser().await;
    let page = browser
        .new_page(&format!("http://a.test:{}/", server.port()))
        .await
        .unwrap();
    for name in (0..40)
        .map(|n| n.to_string())
        .chain(["n0".into(), "n35".into()])
    {
        page.wait_until(Expectation::text(
            format!(".f{name}").as_str(),
            name.as_str(),
        ))
        .timeout(std::time::Duration::from_secs(30))
        .await
        .unwrap();
    }
    let text = |selector: &'static str| {
        let page = page.clone();
        async move {
            let found = page.locator(selector).element().await.unwrap();
            found.text().await.unwrap()
        }
    };
    assert_eq!(text(".all").await, "0");
    assert_eq!(text(".late").await, "13");
    assert_eq!(page.locator(".twice").count().await.unwrap(), 2);
    assert_eq!(page.locator(".twice").all().await.unwrap().len(), 2);
    let ambiguous = page.locator(".twice").state().await.unwrap_err();
    assert_eq!(ambiguous.code(), eoka::ErrorCode::AmbiguousTarget);
    // The third match of the first frame that has three: none does.
    assert!(!page.locator(".twice").nth(2).exists().await.unwrap());
    assert!(!page.locator(".nowhere").exists().await.unwrap());
    let invalid = page.locator("p[[").exists().await.unwrap_err();
    assert_eq!(invalid.code(), eoka::ErrorCode::InvalidArgument);

    // Frames that go away during a search are skipped.
    page.eval("setInterval(() => document.querySelector('iframe[src*=\"//a.\"]')?.remove(), 5)")
        .discard()
        .await
        .unwrap();
    for _ in 0..20 {
        assert!(!page.locator(".nowhere").exists().await.unwrap());
        assert!(page.locator(".f39").exists().await.unwrap());
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local locator fixture"]
async fn a_scoped_locator_searches_the_document_its_iframe_shows() {
    let server = support::HttpFixture::start(|request| async move {
        let site = request.headers.get("host").cloned().unwrap_or_default();
        support::Response::html(&match request.target.as_str() {
            "/pay" => format!(
                r#"<button data-site="{site}" onclick="this.textContent='Paid ' + location.hostname">Pay</button>"#
            ),
            _ => r#"<iframe id="first" src="/pay"></iframe><iframe id="second"></iframe>
<script>document.querySelector('#second').src = location.href.replace('a.test', 'b.test') + 'pay';</script>"#
                .to_owned(),
        })
    })
    .await;
    let browser = support::site_isolated_browser().await;
    let port = server.port().to_owned();
    let page = browser
        .new_page(&format!("http://a.test:{port}/"))
        .await
        .unwrap();
    // Both frames have a Pay button; the scope picks the out-of-process one,
    // which loads after the page.
    let pay = LocatorSpec::role_named("button", "Pay");
    page.wait_until(Expectation::visible(pay.clone().within("#second")))
        .await
        .unwrap();
    let second = page.locator("#second");
    assert_eq!(second.locator(pay.clone()).count().await.unwrap(), 1);
    let button = second.locator(pay).element().await.unwrap();
    assert_eq!(
        button.get_attribute("data-site").await.unwrap().as_deref(),
        Some(format!("b.test:{port}").as_str())
    );
    // An element handle scopes the same way, here to the same-origin frame.
    let first = page.locator("#first").element().await.unwrap();
    first
        .locator("text:Pay")
        .click()
        .expect(Expectation::visible("text:Paid a.test"))
        .timeout(std::time::Duration::from_secs(5))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local locator fixture"]
async fn shadow_controls_in_a_cross_site_frame_take_clicks() {
    let server = support::HttpFixture::start(|request| async move {
        support::Response::html(match request.target.as_str() {
            "/pay" => r"<div id=open></div><div id=closed></div><script>
for (const mode of ['open', 'closed']) {
  const root = document.getElementById(mode).attachShadow({mode});
  root.innerHTML = `<button>${mode} help</button>`;
  root.querySelector('button').onclick = e => { e.target.textContent = `${mode} clicked` };
}</script>",
            _ => r"<script>document.write(`<iframe src=${location.href.replace('a.test', 'b.test')}pay></iframe>`)</script>",
        })
    })
    .await;
    let browser = support::site_isolated_browser().await;
    let page = browser
        .new_page(&format!("http://a.test:{}/", server.port()))
        .await
        .unwrap();
    for mode in ["open", "closed"] {
        page.locator(LocatorSpec::role_named("button", format!("{mode} help")))
            .click()
            .expect(Expectation::visible(format!("text:{mode} clicked")))
            .timeout(std::time::Duration::from_secs(10))
            .await
            .unwrap();
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn a_miss_in_a_very_deep_document_fails_alone_and_deep_closed_roots_resolve() {
    let depth = 150;
    let page_html = format!(
        "<!doctype html><body>{}<span id=host></span>{}<script>\
         const root=document.getElementById('host').attachShadow({{mode:'closed'}});\
         let node=root;for(let i=0;i<80;i++){{node=node.appendChild(document.createElement('div'))}}\
         node.innerHTML='<button>Deep inside</button>'</script>",
        "<div>".repeat(depth),
        "</div>".repeat(depth)
    );
    let page_html: &'static str = Box::leak(page_html.into_boxed_str());
    let server = support::HttpFixture::html(page_html).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let Err(missing) = page.locator("#absent").element().await else {
        panic!("#absent matched");
    };
    assert_eq!(missing.code(), eoka::ErrorCode::ElementNotFound);
    let button = page
        .locator(eoka::LocatorSpec::text("Deep inside"))
        .element()
        .await
        .unwrap();
    assert_eq!(button.tag_name().await.unwrap(), "button");
    browser.close().await.unwrap();
}

/// Items spread over light DOM (with whitespace, comments, inputs whose
/// user-agent shadow roots sit beside them, SVG, a template), an open shadow
/// root and, for `data-c`, a closed one. `data-i` numbers the open matches in
/// composed order.
const MANY: &str = r#"<main id="m"></main><div id="closed-host"></div><script>
const m = document.getElementById('m');
let n = 0;
const item = (tag) => { const e = document.createElement(tag); e.setAttribute('data-i', n++); return e; };
const list = document.createElement('ul');
m.appendChild(list);
for (let i = 0; i < 60; i++) {
  list.appendChild(document.createTextNode('\n  '));
  list.appendChild(document.createComment('c' + i));
  if (i % 7 === 0) list.appendChild(document.createElement('input'));
  const li = item('li');
  li.textContent = 'Item ' + i;
  list.appendChild(li);
}
const tpl = document.createElement('template');
tpl.innerHTML = '<p data-i="no">x</p>';
m.appendChild(tpl);
const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
for (let i = 0; i < 10; i++) {
  const g = document.createElementNS('http://www.w3.org/2000/svg', 'foreignObject');
  g.setAttribute('data-i', n++);
  svg.appendChild(g);
}
m.appendChild(svg);
const host = document.createElement('section');
m.appendChild(host);
const root = host.attachShadow({mode: 'open'});
const deep = document.createElement('div');
root.appendChild(document.createTextNode(' '));
root.appendChild(deep);
for (let i = 0; i < 40; i++) { const s = item('span'); s.textContent = 's' + i; deep.appendChild(s); }
const closed = document.getElementById('closed-host').attachShadow({mode: 'closed'});
for (let i = 0; i < 40; i++) {
  const b = document.createElement('b');
  b.setAttribute('data-c', i);
  closed.appendChild(document.createTextNode(' '));
  closed.appendChild(b);
}
</script>"#;

#[tokio::test]
#[ignore = "requires Chrome; local locator fixture"]
async fn find_all_pins_every_match_through_shadow_roots_in_order() {
    let server = support::HttpFixture::html(MANY).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let items = page.locator("[data-i]").all().await.unwrap();
    assert_eq!(items.len(), 110);
    for (index, item) in items.iter().enumerate() {
        assert_eq!(
            item.get_attribute("data-i").await.unwrap().as_deref(),
            Some(index.to_string().as_str())
        );
    }
    assert_eq!(items[0].text().await.unwrap(), "Item 0");
    assert_eq!(items[109].text().await.unwrap(), "s39");
    let closed = page.locator("[data-c]").all().await.unwrap();
    assert_eq!(closed.len(), 40);
    for (index, item) in closed.iter().enumerate() {
        assert_eq!(
            item.get_attribute("data-c").await.unwrap().as_deref(),
            Some(index.to_string().as_str())
        );
    }
    browser.close().await.unwrap();
}

const TEXT_TARGETS: &str = r##"<nav style="display:none"><a href="#mobile" onclick="out.textContent='hidden login'">Login</a></nav>
<header><a href="#desktop" onclick="out.textContent='login'">Login</a></header>
<div onclick="out.textContent='card'"><button onclick="out.textContent='buy'; event.stopPropagation()">Buy now</button></div>
<a href="#save" onclick="out.textContent='save'"><span>Save</span></a>
<p id="welcome" onclick="out.textContent='welcome'">Welcome</p>
<p id="out">pending</p>"##;

// Regression: text locators returned every matching control, ancestors
// included, and hidden ones: `<div onclick><button>Buy now</button></div>`
// was ambiguous, a hidden mobile "Login" made the visible one ambiguous (and
// `.first()` picked the hidden one), and with `<body onclick>` the text
// `Welcome` resolved to <body> and the click reported success on it.
#[tokio::test]
#[ignore = "requires Chrome; local locator fixture"]
async fn text_locators_pick_the_innermost_rendered_match() {
    let server = support::HttpFixture::html(TEXT_TARGETS).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.eval("document.body.setAttribute('onclick', \"if (event.target === document.body) out.textContent='body'\")")
        .discard()
        .await
        .unwrap();

    for (locator, outcome) in [
        ("text:Login", "login"),
        ("text:Buy now", "buy"),
        ("text:Save", "save"),
        ("text:Welcome", "welcome"),
    ] {
        page.locator(locator)
            .click()
            .options(expect_text("#out", outcome))
            .strict()
            .await
            .unwrap_or_else(|error| panic!("{locator}: {error}"));
    }
    let login = page.locator("text:Login").first().element().await.unwrap();
    assert_eq!(
        login.get_attribute("href").await.unwrap().as_deref(),
        Some("#desktop")
    );
    assert_eq!(page.locator("text:Login").count().await.unwrap(), 1);
    let save = page.locator("text:Save").element().await.unwrap();
    assert_eq!(save.tag_name().await.unwrap(), "a");
    let welcome = page.locator("text:Welcome").element().await.unwrap();
    assert_eq!(
        welcome.get_attribute("id").await.unwrap().as_deref(),
        Some("welcome")
    );
}

const ROWS: &str = r#"<ul>
<li class="row"><a href="/1">Widget 1</a> <span class="price">$1</span> <button>Buy</button></li>
<li class="row"><a href="/10">Widget 10</a> <span class="price">$10</span> <button>Buy</button></li>
<li class="row"><div id="shadowed"></div></li>
</ul><p id="out">pending</p>
<script>
for (const button of document.querySelectorAll('button')) {
    button.onclick = () => { document.querySelector('#out').textContent = button.parentElement.querySelector('a').textContent; };
}
const root = document.querySelector('#shadowed').attachShadow({ mode: 'closed' });
root.innerHTML = '<a href="/s">Shadow widget</a> <span class="price">$5</span>';
</script>"#;

#[tokio::test]
#[ignore = "requires Chrome; local locator fixture"]
async fn scoped_locators_search_one_element_and_its_shadow_roots() {
    let server = support::HttpFixture::html(ROWS).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();

    let mut rows = Vec::new();
    for row in page.locator(".row").all().await.unwrap() {
        let name = row
            .locator("a")
            .element()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let price = row
            .locator(".price")
            .element()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        rows.push(format!("{name} {price}"));
    }
    assert_eq!(rows, ["Widget 1 $1", "Widget 10 $10", "Shadow widget $5"]);

    // A text locator inside the row is unambiguous although `Widget 1`
    // also matches the second row; actions on it are strict within the row.
    let second = page.locator(".row").nth(1);
    assert_eq!(second.locator("text:Widget 1").count().await.unwrap(), 1);
    second
        .locator("role:button:Buy")
        .click()
        .options(expect_text("#out", "Widget 10"))
        .await
        .unwrap();

    // The scope itself is strict, and the error names the whole chain.
    let error = page.locator(".row").locator("a").click().await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::AmbiguousTarget);
    assert!(
        error.to_string().contains("css:.row matched 3 elements"),
        "{error}"
    );
    // The scope's own element is not its descendant.
    assert!(!page
        .locator("#shadowed")
        .locator("#shadowed")
        .exists()
        .await
        .unwrap());
    let miss = page
        .locator(".row")
        .nth(0)
        .locator("text:Widget 10")
        .click()
        .options(
            ActionOptions::default().with_missing_target(std::time::Duration::from_millis(200)),
        )
        .await
        .unwrap_err();
    assert!(
        miss.to_string()
            .contains("css:.row [match 0] >> text:Widget 10 matched nothing"),
        "{miss}"
    );

    // An element scope is pinned to its document like the element.
    let row = page.locator(".row").element().await.unwrap();
    page.goto(&server.url).await.unwrap();
    let Err(stale) = row.locator("a").element().await else {
        panic!("an element scope from an old document resolved");
    };
    assert_eq!(stale.code(), eoka::ErrorCode::TargetStale);
    browser.close().await.unwrap();
}

/// Regression: a link of the same text elsewhere on the page hid the match in
/// the scope, and a wait for that text to go away came true at once.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_scoped_text_locator_looks_only_inside_its_scope() {
    let page_text = "data:text/html,<a href='%23x'>Seed 7</a><div id=results><p>Seed 7</p></div>\
        <button id=scope>Seed 7</button><ul onclick='1'><li id=item><span>Seed 7</span></li></ul>\
        <div id=host></div><pre id=wide>Only here</pre><script>results.onclick=()=>out.textContent='hit';\
        host.attachShadow({mode:'open'}).innerHTML='<p>Seed 7</p>'</script><output id=out></output>";
    let browser = support::browser().await;
    let page = browser.new_page(page_text).await.unwrap();
    for (scope, count) in [("#results", 1), ("#item", 1), ("#host", 1), ("#wide", 0)] {
        let found = page.locator(scope).locator("text:Seed 7");
        assert_eq!(found.count().await.unwrap(), count, "{scope}");
    }
    let results = page.locator("#results");
    results
        .locator("text:Seed 7")
        .click()
        .expect(Expectation::text("#out", "hit"))
        .await
        .unwrap();
    let gone = Expectation::hidden(LocatorSpec::text("Seed 7").within("#results"));
    let short = std::time::Duration::from_millis(300);
    let error = page.wait_until(gone).timeout(short).await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::Timeout, "{error}");
    browser.close().await.unwrap();
}

/// Regression: every search in a document without a root element, as an iframe
/// has for a moment while it changes site, failed as an invalid locator.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_document_without_a_root_element_just_has_no_match() {
    let server = support::HttpFixture::html("<button>Pay</button>").await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.eval("document.documentElement.remove()")
        .discard()
        .await
        .unwrap();
    for spec in ["css:button", "text:Pay", "label:Pay", "role:button:Pay"] {
        let found = page.locator(spec).exists().await;
        assert!(!found.unwrap_or_else(|error| panic!("{spec}: {error}")));
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local locator fixture"]
async fn waits_survive_an_iframe_moving_to_another_process() {
    let server = support::HttpFixture::start(|request| async move {
        support::Response::html(&match request.target.strip_prefix("/pay/") {
            Some(round) => format!("<button>Pay {round}</button>"),
            None => "<iframe></iframe>".to_owned(),
        })
    })
    .await;
    let browser = support::site_isolated_browser().await;
    let port = server.port();
    let page = browser
        .new_page(&format!("http://a.test:{port}/"))
        .await
        .unwrap();
    let frame = page.frames().await.unwrap()[1].info.id.clone();
    // Each round moves the frame into or out of its own process while a wait
    // or a click is looking it up, by its owner element and by its id.
    for round in 0..16 {
        let pay = LocatorSpec::text(format!("Pay {round}"));
        let host = if round % 2 == 0 { "b.test" } else { "a.test" };
        let scoped = if round % 4 < 2 {
            pay.within("iframe")
        } else {
            pay.in_frame(frame.clone())
        };
        page.eval(&format!(
            "document.querySelector('iframe').src = 'http://{host}:{port}/pay/{round}'"
        ))
        .discard()
        .await
        .unwrap();
        let found = if round % 8 < 4 {
            page.wait_until(Expectation::visible(scoped)).await
        } else {
            page.locator(scoped).click().await.map(drop)
        };
        found.unwrap_or_else(|error| panic!("round {round}: {error}"));
    }
    browser.close().await.unwrap();
}
