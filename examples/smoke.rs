//! Smoke test - verify core functionality works end-to-end
//!
//! Run with: cargo run --example smoke

use eoka::{Action, ActionOutcome, Browser, DispatchState, Expectation, LocatorSpec, Result};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::main]
#[expect(clippy::too_many_lines, reason = "a linear demo script")]
async fn main() -> Result<()> {
    let browser = Browser::launch().await?;
    let page = browser.new_page("about:blank").await?;

    // === Element finding ===
    page.goto(r#"data:text/html,<button id="btn">Click Me</button><input type="text" class="input" value="test">"#).await?;
    page.wait_until(Expectation::visible("#btn"))
        .timeout(Duration::from_secs(5))
        .await?;
    assert!(page.locator("#btn").exists().await?);
    assert!(!page.locator("#nope").exists().await?);
    let text: String = page
        .eval("document.getElementById('btn').textContent")
        .await?;
    assert_eq!(text, "Click Me");
    println!("1. Element finding: ok");

    // === Click ===
    page.goto(r#"data:text/html,<button id="btn" onclick="this.textContent='Clicked!'">Click Me</button>"#).await?;
    page.locator("#btn")
        .click()
        .expect(Expectation::text("#btn", "Clicked!"))
        .await?;
    let text: String = page
        .eval("document.getElementById('btn').textContent")
        .await?;
    assert_eq!(text, "Clicked!");
    println!("2. Click: ok");

    // === Text finding + tag_name on focusable element ===
    page.goto(r#"data:text/html,<a href="https://example.com">Sign In</a><button>Submit</button><div>Hello World</div>"#).await?;
    let link = page.locator("text:Sign In").element().await?;
    let tag = link.tag_name().await?;
    assert_eq!(tag, "a");
    assert!(page.locator("text:Hello World").exists().await?);
    assert!(!page.locator("text:Goodbye").exists().await?);
    println!("3. Text finding: ok");

    // === Element inspection on UNFOCUSABLE elements (the bug fix) ===
    page.goto("data:text/html,<div id='info' class='test'>Some Text</div><span>Plain</span>")
        .await?;
    let div = page.locator("#info").element().await?;
    let tag = div.tag_name().await?;
    assert_eq!(tag, "div");
    let cls = div.get_attribute("class").await?;
    assert_eq!(cls, Some("test".to_string()));
    let enabled = div.is_enabled().await?;
    assert!(enabled);
    // Also test on a bare <span> (no id, no href, not focusable)
    let span = page.locator("span").element().await?;
    let tag = span.tag_name().await?;
    assert_eq!(tag, "span");
    println!("4. Element inspection on unfocusable elements: ok");

    // === Skip-click: no wait for the target ===
    page.goto(r#"data:text/html,<a href="https://example.com">Sign In</a><button onclick="this.textContent='Submitted'">Submit</button>"#)
        .await?;
    let skip = |target, expect| {
        page.act(Action::click(target))
            .options(page.action_options().fail_fast().with_expect(expect))
    };
    let missing = skip(LocatorSpec::css("#nonexistent"), None).await;
    assert!(missing
        .err()
        .and_then(|error| error.receipt().map(|receipt| receipt.dispatch))
        .is_some_and(|dispatch| dispatch == DispatchState::NotSent));
    let receipt = skip(
        LocatorSpec::text("Submit"),
        Some(Expectation::Text {
            target: LocatorSpec::css("button"),
            value: "Submitted".into(),
            matching: eoka::TextMatch::Exact,
        }),
    )
    .await?;
    assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete);
    println!("5. Skip-click: ok");

    // === Fill ===
    page.goto(r#"data:text/html,<input id="email" type="text" value="old">"#)
        .await?;
    page.locator("#email").fill("new@test.com").await?;
    let val: String = page.eval("document.getElementById('email').value").await?;
    assert_eq!(val, "new@test.com");
    println!("6. Fill: ok");

    // === Type into ===
    page.goto(r#"data:text/html,<input id="inp" type="text">"#)
        .await?;
    page.locator("#inp")
        .type_text("hello")
        .expect(Expectation::Value {
            target: LocatorSpec::css("#inp"),
            value: "hello".into(),
        })
        .await?;
    let val: String = page.eval("document.getElementById('inp').value").await?;
    assert_eq!(val, "hello");
    println!("7. Type into: ok");

    // === Wait for text ===
    page.goto(r"data:text/html,<script>setTimeout(() => { document.body.innerHTML = '<div>Loaded!</div>'; }, 200);</script>").await?;
    page.wait_until(Expectation::visible("text:Loaded!"))
        .timeout(Duration::from_secs(5))
        .await?;
    println!("8. Wait for text: ok");

    // === Wait for visible ===
    page.goto(r#"data:text/html,<div id="box" style="display:none">Hidden</div><script>setTimeout(() => document.getElementById('box').style.display='block', 200);</script>"#).await?;
    page.wait_until(Expectation::visible("#box"))
        .timeout(Duration::from_secs(5))
        .await?;
    println!("9. Wait for visible: ok");

    // === Selector fallback: a selector list returns the first match ===
    page.goto(r#"data:text/html,<input name="email" type="text">"#)
        .await?;
    let _el = page
        .locator("#email, input[name='email']")
        .element()
        .await?;
    println!("10. Selector fallback: ok");

    // === Debug state ===
    page.goto("data:text/html,<form><input><input><button>Go</button></form><a>Link</a>")
        .await?;
    let [inputs, buttons, links, forms]: [u32; 4] = page
        .eval("['input','button','a','form'].map(t => document.querySelectorAll(t).length)")
        .await?;
    assert_eq!([inputs, buttons, links, forms], [2, 1, 1, 1]);
    println!(
        "11. Debug state: ok (inputs={inputs}, buttons={buttons}, links={links}, forms={forms})"
    );

    // === Screenshot ===
    let png = page.screenshot().await?;
    assert!(png.len() > 100);
    assert_eq!(&png[0..4], &[0x89, 0x50, 0x4E, 0x47]);
    println!("12. Screenshot: ok ({} bytes)", png.len());

    // === JavaScript evaluate ===
    let result: i32 = page.eval("1 + 2").await?;
    assert_eq!(result, 3);
    let result: String = page.eval("'hello' + ' world'").await?;
    assert_eq!(result, "hello world");
    println!("13. JS evaluate: ok");

    // === is_visible + bounding_box ===
    page.goto(r#"data:text/html,<div id="vis">Visible</div><div id="hid" style="display:none">Hidden</div>"#).await?;
    let vis = page.locator("#vis").element().await?;
    assert!(vis.is_visible().await?);
    let bbox = vis.bounding_box().await?;
    assert!(bbox.is_some());
    let hid = page.locator("#hid").element().await?;
    assert!(!hid.is_visible().await?);
    let bbox = hid.bounding_box().await?;
    assert!(bbox.is_none());
    println!("14. is_visible + bounding_box: ok");

    // === is_checked + value ===
    page.goto(r#"data:text/html,<input id="cb" type="checkbox"><input id="txt" type="text" value="hello">"#).await?;
    let cb = page.locator("#cb").element().await?;
    assert!(!cb.is_checked().await?);
    page.eval("document.getElementById('cb').checked = true")
        .discard()
        .await?;
    let cb = page.locator("#cb").element().await?;
    assert!(cb.is_checked().await?);
    let txt = page.locator("#txt").element().await?;
    assert_eq!(txt.value().await?, "hello");
    println!("15. is_checked + value: ok");

    // === css computed style ===
    page.goto(r#"data:text/html,<div id="styled" style="color: rgb(255, 0, 0); font-size: 20px;">Red</div>"#).await?;
    let el = page.locator("#styled").element().await?;
    let color = el.css("color").await?;
    assert_eq!(color, "rgb(255, 0, 0)");
    println!("16. css: ok");

    // === Element::text ===
    page.goto(r#"data:text/html,<p id="t">Hello World</p>"#)
        .await?;
    let el = page.locator("#t").element().await?;
    let text = el.text().await?;
    assert_eq!(text, "Hello World");
    println!("17. Element::text: ok");

    // === wait_until a URL ===
    page.wait_until(Expectation::url_contains("data:"))
        .timeout(Duration::from_secs(5))
        .await?;
    println!("18. wait_until url_contains: ok");

    // === locator_text with an explicit index ===
    page.goto(r"data:text/html,<div>Apple</div><span>Apple</span><p>Apple</p><div>Banana</div>")
        .await?;
    let apples = page.locator(LocatorSpec::text("Apple"));
    assert!(apples.clone().nth(2).state().await?.is_some());
    assert!(apples.nth(3).state().await?.is_none());
    println!("19. locator_text: ok (found 3)");

    // === with_retry ===
    // A thrown page exception is `javascript_error`, which is retryable.
    let result = eoka::with_retry(3, Duration::from_millis(100), || async {
        page.eval::<String>(
            "window.__attempts = (window.__attempts || 0) + 1; \
                 if (window.__attempts < 3) throw new Error('not yet'); 'done'",
        )
        .await
    })
    .await?;
    assert_eq!(result, "done");
    println!("20. with_retry: ok");

    // === content + text (page-level) ===
    page.goto(r"data:text/html,<!DOCTYPE html><html><body><p>Page text here</p></body></html>")
        .await?;
    let html = page.content().await?;
    assert!(html.contains("<p>Page text here</p>"));
    let text = page.text().await?;
    assert!(text.contains("Page text here"));
    assert!(!text.contains("<p>"));
    println!("21. content + text: ok");

    // === JPEG screenshot ===
    let jpeg = page.screenshot().jpeg(80).await?;
    assert!(jpeg.len() > 100);
    assert_eq!(&jpeg[0..2], &[0xFF, 0xD8]);
    println!("22. JPEG screenshot: ok ({} bytes)", jpeg.len());

    // === HTTP page from a local fixture ===
    // goto returns once the navigation commits and the document is interactive.
    let origin = serve_once_per_request().await?;
    page.goto(&origin).await?;
    let url = page.url().await?;
    assert!(url.starts_with("http://127.0.0.1"));
    let title = page.title().await?;
    assert_eq!(title, "Local fixture");
    println!("23. HTTP page: ok (url={url}, title={title})");

    // === Cookies ===
    page.set_cookies([eoka::SessionCookie::new(
        "test_cookie",
        "test_value",
        "127.0.0.1",
    )])
    .await?;
    let cookies = page.cookies().await?;
    let found = cookies
        .iter()
        .any(|c| c.name == "test_cookie" && c.value == "test_value");
    assert!(found, "Cookie not found");
    println!("24. Cookies: ok");

    browser.close().await?;
    println!("\n=== ALL 24 SMOKE TESTS PASSED ===");
    Ok(())
}

/// A loopback HTTP server that answers every request with one small page, so
/// the example needs no network.
async fn serve_once_per_request() -> Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}/", listener.local_addr()?);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = [0u8; 2048];
                if socket.read(&mut request).await.is_err() {
                    return;
                }
                let body = "<!doctype html><title>Local fixture</title><h1>Hello</h1>";
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    Ok(origin)
}
