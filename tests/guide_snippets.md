<!-- Generated from docs/*.md by src/guides.rs; do not edit. Regenerate: EOKA_UPDATE_GUIDES=1 cargo test --lib guides -->

docs/actions.md:20

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
page.locator("#email").fill("user@example.com").await?;
page.locator("role:button:Log in")
    .click()
    .human()                                            // a person's pace in Mode::Plain too
    .expect(Expectation::text_contains("#welcome", "Welcome back"))
    .timeout(Duration::from_secs(10))                   // one deadline for the whole action
    .await?;
Ok(())
}
fn main() {}
```

docs/actions.md:86

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
let receipt = page.locator("#save").click().expect(Expectation::visible("#saved")).await?;
assert_eq!(receipt.action, ActionKind::Click);
assert_eq!(receipt.verification, Some(Evidence::Visible));
println!("took {:?}", receipt.elapsed);
Ok(())
}
fn main() {}
```

docs/actions.md:111

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser, page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
let receipt = page.locator("text:Open report").click()
    .destination(Destination::NewTab)
    .expect(Expectation::visible("#report"))
    .await?;
if let Some(id) = &receipt.destination_target_id {
    let popup = browser.attach_page(id).await?;
    println!("{}", popup.title().await?);
}
Ok(())
}
fn main() {}
```

docs/actions.md:174

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
page.locator("#button").element().await?;                 // CSS selector, first match
page.locator("#email, [name='email']").element().await?;  // selector list: first match in the document
page.locator(".item").all().await?;                       // all matches, as pinned Element handles
page.locator("text:Sign In").element().await?;            // by visible text, interactive first
page.locator("text:Apple").nth(1);                        // 2nd match (interactive ones first, see below)
page.locator("#popup").exists().await?;                   // Ok(false) on a miss; errors propagate

// What a person or screen reader sees: implicit ARIA roles and accessible names.
page.locator("role:button:save")                  // <button>Save draft</button>
    .click()
    .expect(Expectation::visible("#saved"))
    .await?;
page.locator(LocatorSpec::role("link")).count().await?;        // every exposed link
page.locator("label:email").fill("a@b.c").await?;              // <label>, aria-label(ledby)
Ok(())
}
fn main() {}
```

docs/actions.md:197

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
for row in page.locator(".product").all().await? {   // each row's own link and price
    let name = row.locator("a").element().await?.text().await?;
    let price = row.locator(".price").element().await?.text().await?;
    println!("{name}: {price}");
}
page.locator("tr.order").nth(2).locator("role:button:Cancel").click().await?;
Ok(())
}
fn main() {}
```

docs/actions.md:410

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page, frame_id: eoka::FrameId) -> std::result::Result<(), Box<dyn std::error::Error>> {
let receipt = page.locator("#button").click().await?;     // dispatched; outcome unknown
if receipt.effect == Some(ClickEffect::None) { /* nothing visibly happened */ }
// By visible text. In Mode::Stealth (the default) clicks, hovers and typing
// already move like a person; .human() asks for it in Mode::Plain too.
page.locator("text:Submit").click().human().await?;
// Skip the human pointer path on a stealth page.
page.act(Action::Click { target: "#fast".into(), pace: Some(Pace::Native), count: ClickCount::Single })
    .await?;
page.locator("#row").double_click().await?;

// Proven: VerifiedComplete, or Err with a receipt. Applies to this call only.
page.locator("#button").click()
    .expect(Expectation::text("#status", "Done"))
    .timeout(Duration::from_secs(5))
    .await?;

// Closed shadow roots, in any frame: locators search every shadow root, open
// or closed, so a plain locator click reaches them.
page.locator("#consent").click().await?;                      // top frame first
page.locator(LocatorSpec::css("input[type='checkbox']").in_frame(&frame_id))
    .click()
    .await?;

// Raw pointer input at viewport coordinates. Call release_all_inputs before
// close if an operation is interrupted.
let mouse = page.mouse();
mouse.click(120.0, 80.0).await?;
mouse.move_to(100.0, 100.0).await?;
mouse.down(100.0, 100.0, eoka::MouseButton::Left).await?;
mouse.move_to(300.0, 100.0).await?;
mouse.up(300.0, 100.0, eoka::MouseButton::Left).await?;
Ok(())
}
fn main() {}
```

docs/actions.md:449

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
page.keyboard().down("ControlOrMeta").await?;
page.mouse().click(120.0, 80.0).await?;
page.keyboard().up("ControlOrMeta").await?;
Ok(())
}
fn main() {}
```

docs/actions.md:470

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
page.locator("#delete").click().await?;     // opens "Are you sure?"
if let Some(dialog) = page.dialog() {
    println!("{:?}: {}", dialog.kind, dialog.message);
    page.handle_dialog(DialogResponse::Accept).await?;
}
page.wait_until(Expectation::text("#status", "Deleted")).await?;
Ok(())
}
fn main() {}
```

docs/actions.md:487

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
page.locator("#email").fill("user@example.com").await?;     // clear + type + verify
page.locator("#volume").fill("50").await?;                    // range: validates, sets, input/change
page.locator("#search").type_text("query").await?;   // append; proves dispatch only
page.act(Action::insert_text("more")).await?;                       // into the focused control
// Machine-speed keys on a stealth page (InputMode::Sequential).
page.act(Action::Fill { target: "#q".into(), value: "fast".into(), input_mode: Some(InputMode::Sequential) })
    .await?;
Ok(())
}
fn main() {}
```

docs/actions.md:569

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
let receipt = page.locator("#card").fill("4242424242424242").await?;
if receipt.effect == Some(ClickEffect::ValueChange) {
    println!("{:?}", page.locator("#card").element().await?.value().await?);   // "4242 4242 4242 4242"
}
Ok(())
}
fn main() {}
```

docs/actions.md:627

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
page.wait_until(Expectation::visible("#email")).await?;     // visible CSS + nonzero box
page.wait_until(Expectation::hidden(".loading"))
    .timeout(Duration::from_secs(5))
    .await?;
page.wait_until(Expectation::visible("text:Success")).await?;
page.wait_until(Expectation::url_contains("dashboard")).await?;
page.wait_until(Expectation::url("/home?tab=1")).await?;    // path and query, on any host
page.wait_until(Expectation::all([
    Expectation::url_contains("/done"),
    Expectation::DocumentReady,
    Expectation::enabled("role:button:Continue"),
]))
.timeout(Duration::from_secs(10))
.await?;
// XHR/fetch idle for 500ms; also works as an action's `.expect(..)`.
page.wait_until(Expectation::network_idle(Duration::from_millis(500))).await?;
page.locator("#load-more")
    .click()
    .expect(Expectation::network_idle(Duration::from_millis(500)))
    .await?;
Ok(())
}
fn main() {}
```

docs/actions.md:689

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
let elem = page.locator("#btn").element().await?;
elem.click().await?;
elem.click().human().await?;        // a person's pace in Mode::Plain too
elem.is_visible().await?;           // Result<bool>
elem.bounding_box().await?;         // Option<BoundingBox>: None when not rendered; handles rotated elements
elem.center().await?;               // (x, y) viewport coordinates
elem.get_attribute("href").await?;  // Option<String>
elem.tag_name().await?;
elem.value().await?;
elem.text().await?;
elem.outer_html().await?;
elem.is_enabled().await?;
elem.is_checked().await?;
elem.css("color").await?;
elem.scroll_into_view().await?;
Ok(())
}
fn main() {}
```

docs/actions.md:728

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser, page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
page.act(Action::press_key("Enter")).await?;
page.act(Action::press_key("ControlOrMeta+A")).await?;  // select all; +C copies, +V pastes
let keyboard = page.keyboard();            // held across calls, browser-native CDP input
keyboard.down("Shift").await?;
keyboard.press("ArrowRight").await?;       // down + up while Shift is held
keyboard.up("Shift").await?;
page.release_all_inputs().await?; // cleanup interrupted held input

page.locator("#menu").hover().await?;
page.locator("#menu").hover().human().await?;          // a person's pace in Mode::Plain too

page.locator("#country").select(["US"]).await?;                       // by value
page.locator("#country").select_by_label(["United States"]).await?;
page.locator("#tags").select(["rust", "cdp"]).await?;                 // a multiple select

page.locator("input[type='file']").upload(["/path/to/file.pdf"]).await?;   // any AsRef<Path>
page.locator("input[type='file']").upload(["/a.pdf", "/b.pdf"]).await?;
Ok(())
}
fn main() {}
```

docs/actions.md:778

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
let human = eoka::stealth::Human::new(&page);
let result = tokio::time::timeout(
    std::time::Duration::from_secs(5),
    human.drag_horizontal_by(120.0, 120.0, 150.0),
).await;
human.finish_drag_cleanup().await?;
result??;
Ok(())
}
fn main() {}
```

docs/actions.md:817

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
let receipt = page
    .locator("#save").click()
    .expect(Expectation::visible("#confirmation"))
    .timeout(Duration::from_secs(5))
    .await?;
Ok(())
}
fn main() {}
```

docs/browser.md:16

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser, config: eoka::BrowserConfig, page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
let browser = Browser::launch().await?;
let browser = Browser::launch_with(|config| {
    config.launch.headless = false; // visible window
    config.proxy = Some(eoka::Proxy::new("http://127.0.0.1:8080"));
}).await?;
let browser = Browser::launch().config(config).await?; // a BrowserConfig
let page = browser.new_page("https://example.com").await?;
for tab in browser.tabs().await? {
    if tab.url.contains("example.com") {
        browser.activate_tab(&tab.id).await?;
    } else {
        browser.close_tab(&tab.id).await?;
    }
}
browser.close().await?;
Ok(())
}
fn main() {}
```

docs/browser.md:36

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser) -> std::result::Result<(), Box<dyn std::error::Error>> {
let page1 = browser.new_page("data:text/html,<title>one</title>").await?;
let page2 = browser.new_page("data:text/html,<title>two</title>").await?;
browser.activate_tab(page1.target_id()).await?;
browser.close_tab(page2.target_id()).await?;
Ok(())
}
fn main() {}
```

docs/browser.md:58

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser, config: eoka::BrowserConfig, page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
// Isolated cookies, storage and cache inside one Chrome (~0.1s to open).
let context = browser.new_context().await?;
let page = context.new_page("https://example.com").await?;
context.close().await?; // closes its pages and discards its storage

// Browsers launched ahead of time; acquire() hands one over at once.
let pool = eoka::BrowserPool::new(config, 4).await?;
let browser = pool.acquire().await?; // a replacement launches in the background
pool.close().await?;
Ok(())
}
fn main() {}
```

docs/browser.md:88

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser) -> std::result::Result<(), Box<dyn std::error::Error>> {
let browser = Browser::launch_with(|c| {
    c.launch.extra_args.push("--remote-debugging-port=0".into());
})
.await?;
let endpoint = browser.endpoint().expect("a launch with a port has one").to_owned();
// In another process:
let client = eoka::Browser::connect(endpoint.as_str())
    .stealth(eoka::Stealth::default(), eoka::Viewport::default())
    .await?;
let context = client.new_context().await?;
Ok(())
}
fn main() {}
```

docs/browser.md:120

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser, config: eoka::BrowserConfig, page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
let browser = eoka::Browser::launch_with(|config| {
    config.launch.extra_args.push("--webrtc-ip-handling-policy=disable_non_proxied_udp".into());
})
.await?;

// One proxy per line (any form Proxy::parse takes), optionally its country.
let pool = eoka::ProxyPool::parse(
    "http://user:pass@203.0.113.7:8080 DE
     203.0.113.8:8080:user:pass JP
     socks5://198.51.100.4:1080",
)?;

// Sticky per session key: alice keeps her IP until it is blocked.
let alice = browser.new_context().proxy(pool.sticky("alice")?).await?;
assert_eq!(alice.timezone(), Some("Europe/Berlin"));
let page = alice.new_page("https://example.com").await?;

// Rotate on block: cool the proxy down for 10 minutes, move alice to another.
if page.text().await?.contains("Access denied") {
    alice.close().await?;
    let alice = browser.new_context().proxy(pool.rotate("alice")?).await?;
    alice.new_page("https://example.com").await?;
}
Ok(())
}
fn main() {}
```

docs/browser.md:194

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser, page: eoka::Page, target_id: eoka::TargetId) -> std::result::Result<(), Box<dyn std::error::Error>> {
// Start Chrome yourself: chrome --remote-debugging-port=9222
let browser = Browser::connect(9222).await?;                // HTTP discovery
// or the ws:// URL from http://localhost:9222/json/version:
let browser = Browser::connect("ws://127.0.0.1:9222/devtools/browser/...").await?;

for tab in browser.tabs().await? {
    println!("{} — {}", tab.title, tab.url);
}
let page = browser.attach_page(&target_id).await?;
browser.disconnect().await?;                                // leaves Chrome running
Ok(())
}
fn main() {}
```

docs/browser.md:292

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser) -> std::result::Result<(), Box<dyn std::error::Error>> {
let browser = Browser::launch_with(|c| {
    c.launch.extra_args.push("--remote-debugging-port=0".into());
})
.await?;
let proxy = browser.serve_cdp(eoka::cdp::CdpProxyOptions::default()).await?;
println!("{}", proxy.ws_url()); // connectOverCDP / puppeteer.connect / Browser(cdp_url=...)
Ok(())
}
fn main() {}
```

docs/browser.md:325

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser) -> std::result::Result<(), Box<dyn std::error::Error>> {
#[derive(serde::Serialize)]
struct GetHistogram<'a> {
    name: &'a str,
}

#[derive(serde::Deserialize)]
struct Histogram {
    histogram: serde_json::Value,
}

impl eoka::cdp::Command for GetHistogram<'_> {
    const METHOD: &'static str = "Browser.getHistogram";
    type Response = Histogram;
}

let startup = browser.execute(&GetHistogram { name: "Startup.FirstWebContents.NonEmptyPaint3" }).await?;
println!("{}", startup.histogram);
Ok(())
}
fn main() {}
```

docs/configuration.md:17

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser, config: eoka::BrowserConfig) -> std::result::Result<(), Box<dyn std::error::Error>> {
let browser = Browser::launch_with(|config| {
    config.launch.headless = false;
    config.proxy = Some(
        eoka::Proxy::new("http://127.0.0.1:8080").with_credentials("user", "pass"),
    );
    if let Some(stealth) = config.stealth_mut() {
        stealth.timezone = eoka::Timezone::Fixed("Europe/Berlin".into());
    }
}).await?;
Ok(())
}
fn main() {}
```

docs/configuration.md:151

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser, config: eoka::BrowserConfig) -> std::result::Result<(), Box<dyn std::error::Error>> {
let browser = Browser::launch_with(|config| {
    config.launch.chrome_path = Some("/opt/chrome-for-testing/chrome".into());
    config.launch.runtime_dir = Some("/var/lib/my-app/browser-runtime".into());
    config.launch.sandbox = true;
}).await?;
assert!(browser.owns_process());
println!("{}", browser.version().await?); // actual CDP browser product
browser.close().await?;
Ok(())
}
fn main() {}
```

docs/configuration.md:191

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser, config: eoka::BrowserConfig) -> std::result::Result<(), Box<dyn std::error::Error>> {
let mut config = BrowserConfig::visible(); // headless: false
config.viewport = Viewport::new(1366, 768);
config.launch.profile = Profile::durable("/var/lib/my-app/profile");
if let Some(stealth) = config.stealth_mut() {
    stealth.timezone = eoka::Timezone::Fixed("Europe/Berlin".into());
}

let browser = Browser::launch().config(config).await?;
Ok(())
}
fn main() {}
```

docs/network.md:13

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser, page: eoka::Page, headers: std::collections::HashMap<String, String>) -> std::result::Result<(), Box<dyn std::error::Error>> {
let cookies = page.cookies().await?;        // for the current URL
let every_site = page.all_cookies().await?; // whole browser context

// Like Playwright's storageState: cookies for every site in this page's browser
// context, so protect it like a password. This includes a browser you attached to.
// Storage covers the current origin only. Restoring replaces all cookies, except
// in `Mode::Plain`, where saved cookies are merged in and nothing is deleted.
let state = page.capture_state().await?;
state.save("state.json")?;                      // 0600, atomic
let state = eoka::BrowserState::load("state.json")?;
page.restore_state(&state).await?;

// One setter for one cookie or many; an empty domain means this page's host.
page.set_cookies([eoka::SessionCookie::new("name", "value", "example.com")]).await?;
page.delete_cookie("name", None).await?;
page.clear_all_cookies().await?;
page.set_cookies(every_site).await?;

// Persistent extra headers for every request from this tab, its iframes and its
// workers, whatever site it goes to.
page.set_extra_headers(headers).await?;
page.set_extra_headers(std::collections::HashMap::new()).await?;   // clear

// Page-scoped, bounded capture; oldest requests are evicted first.
let capture = page.capture_requests(eoka::RequestCaptureOptions::default()).await?;
page.goto("https://example.com").await?;
for request in capture.requests() {
    println!("{} {}", request.method, request.url);
}
let first = capture.requests().into_iter().next().unwrap();
let body = capture.response_body(&first.request_id).await?;
let retained = capture.stop().await;
Ok(())
}
fn main() {}
```

docs/network.md:64

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet() -> std::result::Result<(), Box<dyn std::error::Error>> {
let session = eoka::BrowserSession::load("session.json")?;
let header = session.cookie_header_for("https://example.com/account")?;
let cookies = session.cookies_for_url("https://example.com/account")?;
Ok(())
}
fn main() {}
```

docs/network.md:78

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(browser: eoka::Browser, page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
let mut request = eoka::FetchRequest::get("https://api.example.com/v1/items?page=2");
request.referrer = Some("https://www.example.com/items".into());
let response = browser.fetch(&request).await?;
println!("{} {}", response.status, response.body);
Ok(())
}
fn main() {}
```

docs/network.md:108

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
let mut request = eoka::FetchRequest::get("/api/me");
request.max_bytes = 8192;
let response = page.fetch(&request).await?;
assert!(response.bytes_read <= 8192);
Ok(())
}
fn main() {}
```

docs/pages.md:15

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
page.goto("https://example.com").await?;
page.goto("https://example.com")
    .referrer("https://example.org/")
    .headers([("X-Request-Id", "42")])     // this navigation only
    .await?;
page.act(Action::reload()).await?;
page.act(Action::back()).await?;
page.act(Action::forward()).await?;
Ok(())
}
fn main() {}
```

docs/pages.md:55

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
page.url().await?;
page.title().await?;
page.content().await?;              // full HTML
page.text().await?;                 // visible text
page.screenshot().await?;           // PNG bytes of the viewport
page.screenshot().jpeg(80).await?;  // JPEG at quality 80; see Typed screenshots
Ok(())
}
fn main() {}
```

docs/pages.md:66

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
use eoka::Frame;

let count: i32 = page.eval("document.querySelectorAll('li').length").await?;
page.eval("window.scrollTo(0, 1000)").discard().await?;
let title: String = page.eval("document.title").no_await().await?;
let sum: i64 = page.eval_fn("(a, b) => a + b", &[1.into(), 2.into()]).await?;
let title: String = page
    .eval("document.title")
    .frame(Frame::element("iframe#widget"))
    .await?;

for frame in page.frames().await? {
    let title: String = page
        .eval("document.title")
        .frame(Frame::Id(frame.info.id.clone()))
        .await?;
    let parent = &frame.info.parent_id;   // None for the main frame
}
Ok(())
}
fn main() {}
```

docs/pages.md:145

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
page.set_bypass_csp(true).await?;           // disable CSP
page.set_javascript_enabled(false).await?;  // disable JS entirely (before navigation)
page.set_user_agent("custom UA").await?;
page.handle_dialog(DialogResponse::Accept).await?;                // alert/confirm OK
page.handle_dialog(DialogResponse::Prompt("Ada".into())).await?;  // prompt() text, OK
page.handle_dialog(DialogResponse::Dismiss).await?;               // Cancel
let open = page.dialog();  // the dialog open now: kind, message, url, default_prompt
Ok(())
}
fn main() {}
```

docs/pages.md:166

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
page.set_viewport(Some(Viewport::new(640, 360).scaled(2.0))).await?;
let png = page.screenshot().await?;
page.set_viewport(None).await?;
Ok(())
}
fn main() {}
```

docs/pages.md:202

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
use eoka::{ScreenshotClip, ScreenshotExtent, ScreenshotFormat};

let webp = page
    .screenshot()
    .format(ScreenshotFormat::Webp)
    .quality(90)
    .extent(ScreenshotExtent::Clip(ScreenshotClip { x: 20.0, y: 100.0, width: 320.0, height: 180.0 }))
    .await?;
let full_png = page.screenshot().full_page().await?;
let full_jpeg = page.screenshot().jpeg(80).full_page().await?;
Ok(())
}
fn main() {}
```

docs/pages.md:234

```rust,no_run
#![allow(unused)]
use eoka::*;
use std::time::Duration;
async fn snippet(page: eoka::Page) -> std::result::Result<(), Box<dyn std::error::Error>> {
use eoka::NativeRecordingOptions;
use std::io::Write;

let mut options = NativeRecordingOptions::default();
options.max_width = Some(1280);
options.max_height = Some(720);
options.fps = Some(30.0);
let recording = page.start_recording(options).await?;
// Drive the page while recording, then explicitly finalize.
recording.stop().await?;
let mut file = std::fs::OpenOptions::new()
    .write(true).create_new(true).open("capture.mp4")?;
loop {
    let chunk = recording.read_chunk().await?;
    file.write_all(&chunk.data)?;
    if chunk.eof { break; }
}
recording.close().await?;
file.flush()?;
Ok(())
}
fn main() {}
```
