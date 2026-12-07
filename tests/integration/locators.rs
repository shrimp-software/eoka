use crate::support;

use eoka::{ActionOptions, Expectation, LocatorQuery, LocatorSpec};

fn expect_text(selector: &str, value: &str) -> ActionOptions {
    ActionOptions::expecting(Expectation::Text {
        target: LocatorSpec::css(selector),
        value: value.into(),
        contains: false,
    })
    .with_timeout_ms(3000)
}

async fn value(page: &eoka::Page, selector: &str) -> String {
    page.find(selector).await.unwrap().value().await.unwrap()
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
    page.locator_role_named("button", "save")
        .click(expect_text("#out", "saved"))
        .await
        .unwrap();
    page.locator_role_named("button", "custom")
        .click(expect_text("#out", "custom"))
        .await
        .unwrap();
    page.locator_role_named("checkbox", "Remember")
        .click(expect_text("#out", "checked"))
        .await
        .unwrap();
    page.locator_role_named("textbox", "search the")
        .fill("eoka", ActionOptions::default())
        .await
        .unwrap();
    assert_eq!(value(&page, "#q").await, "eoka");

    let count = |spec: LocatorSpec| {
        let page = page.clone();
        async move { page.locator_spec(spec).count().await.unwrap() }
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
            exact: true,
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
        page.locator_label(label)
            .fill(text, ActionOptions::default())
            .await
            .unwrap();
        assert_eq!(value(&page, selector).await, text, "label {label}");
    }
    let exact = LocatorSpec::new(LocatorQuery::Label {
        text: "Email".into(),
        exact: true,
    });
    assert_eq!(page.locator_spec(exact).count().await.unwrap(), 0);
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
    let items = page.find_all("li").await.unwrap();
    let mut texts = Vec::new();
    for item in &items {
        texts.push(item.text().await.unwrap());
    }
    assert_eq!(texts, ["one", "two", "three", "four"]);

    page.locator("#deep")
        .click(expect_text("#out", "deep"))
        .await
        .unwrap();
    page.find_by_text("Deep action").await.unwrap();
    assert_eq!(
        page.locator_role_named("button", "deep")
            .count()
            .await
            .unwrap(),
        1
    );
    page.locator_label("nickname")
        .fill("shrimp", ActionOptions::default())
        .await
        .unwrap();
    let nickname = page.locator_label("nickname").first();
    assert!(nickname.state().await.unwrap().is_some());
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
        .locator_spec("placeholder:Search".parse().unwrap())
        .fill("x", ActionOptions::default().with_missing_target_ms(1000))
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
        .click(expect_text("#out", "waiting"))
        .await
        .unwrap();
    page.locator_spec(LocatorSpec::text("Late result"))
        .click(expect_text("#out", "late"))
        .await
        .unwrap();
}
