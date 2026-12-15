use crate::support;
use std::time::Duration;

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_type_into_input() {
    let browser = support::pinned(|_| {})
        .await
        .expect("Failed to launch browser");
    let page = browser
        .new_page("about:blank")
        .await
        .expect("Failed to create page");

    page.goto(
        r#"data:text/html,
        <input type="text" id="input" value="">
    "#,
    )
    .await
    .expect("Failed to navigate");

    // Type into the input
    page.locator("#input")
        .type_text("Hello World")
        .expect(eoka::Expectation::Value {
            target: eoka::LocatorSpec::css("#input"),
            value: "Hello World".into(),
        })
        .await
        .expect("Failed to type");

    // Check the value
    let value: String = page
        .eval("document.getElementById('input').value")
        .await
        .expect("Failed to evaluate");
    assert_eq!(value, "Hello World");

    browser.close().await.expect("Failed to close browser");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_select_dropdown() {
    let browser = support::pinned(|_| {})
        .await
        .expect("Failed to launch browser");
    let page = browser
        .new_page("about:blank")
        .await
        .expect("Failed to create page");

    page.goto(
        r#"data:text/html,
        <select id="country">
            <option value="us">United States</option>
            <option value="uk">United Kingdom</option>
            <option value="de">Germany</option>
        </select>
    "#,
    )
    .await
    .expect("Failed to navigate");

    // Select by value
    page.locator("#country")
        .select(["uk"])
        .await
        .expect("Failed to select");

    let value: String = page
        .eval("document.getElementById('country').value")
        .await
        .expect("Failed to evaluate");
    assert_eq!(value, "uk");

    // Select by text
    page.locator("#country")
        .select_by_label(["Germany"])
        .await
        .expect("Failed to select by text");

    let value: String = page
        .eval("document.getElementById('country').value")
        .await
        .expect("Failed to evaluate");
    assert_eq!(value, "de");

    browser.close().await.expect("Failed to close browser");
}

// A select that picks nothing says why: the options it has, or that the
// element is not a select at all.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn select_without_a_match_lists_the_options_or_names_the_wrong_element() {
    let browser = support::pinned(|_| {}).await.unwrap();
    let page = browser
        .new_page(
            "data:text/html,<select id=s><option value=r>Red<option value=g disabled>Green<option value=b>Blue Sky</select><input id=i>",
        )
        .await
        .unwrap();
    let missing = page
        .locator("#s")
        .select_by_label(["Purple"])
        .await
        .unwrap_err();
    assert_eq!(missing.code(), eoka::ErrorCode::TargetUnavailable);
    assert!(
        missing
            .to_string()
            .ends_with("label \"Purple\"; options: Red, Blue Sky"),
        "{missing}"
    );
    let by_value = page.locator("#s").select(["x"]).await.unwrap_err();
    assert!(
        by_value.to_string().contains("the value \"x\""),
        "{by_value}"
    );
    let input = page.locator("#i").select(["x"]).await.unwrap_err();
    assert_eq!(input.code(), eoka::ErrorCode::UnsupportedInput, "{input}");
    browser.close().await.unwrap();
}

// A person's pick fires trusted `input` and `change`; a script assignment
// fires untrusted ones. Disabled options are skipped, as the popup does.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn select_fires_the_trusted_events_of_a_person_picking() {
    let browser = support::pinned(|_| {}).await.unwrap();
    let page = browser
        .new_page(
            "data:text/html,<select id=s><option value=a>A<option value=b disabled>B<option value=c>C<option value=d>D</select>\
             <script>window.events=[];for(const t of ['input','change'])s.addEventListener(t,e=>events.push([t,e.isTrusted,s.value]))</script>",
        )
        .await
        .unwrap();
    page.locator("#s").select(["d"]).await.unwrap();
    page.locator("#s").select(["c"]).await.unwrap();
    let events: serde_json::Value = page.eval("events").await.unwrap();
    // macOS draws the popup as a native menu that dispatched keys never
    // reach, so there the value is assigned by script.
    let trusted = !cfg!(target_os = "macos");
    assert_eq!(
        events,
        serde_json::json!([
            ["input", trusted, "d"],
            ["change", trusted, "d"],
            ["input", trusted, "c"],
            ["change", trusted, "c"]
        ])
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_select_invalid_option() {
    let browser = support::pinned(|_| {})
        .await
        .expect("Failed to launch browser");
    let page = browser
        .new_page("about:blank")
        .await
        .expect("Failed to create page");

    page.goto(
        r#"data:text/html,
        <select id="country">
            <option value="us">United States</option>
        </select>
    "#,
    )
    .await
    .expect("Failed to navigate");

    // Try to select non-existent value - should error
    let result = page.locator("#country").select(["invalid"]).await;
    assert!(result.is_err());

    browser.close().await.expect("Failed to close browser");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_fill_range_dispatches_events_and_rejects_invalid_values() {
    let browser = support::pinned(|_| {})
        .await
        .expect("Failed to launch browser");
    let page = browser
        .new_page("about:blank")
        .await
        .expect("Failed to create page");
    page.goto(r"data:text/html,<input id='range' type='range' min='0' max='10' step='2' value='2'><input id='text' value='old'><script>window.rangeEvents=[];const range=document.getElementById('range');for(const type of ['input','change'])range.addEventListener(type,()=>window.rangeEvents.push(type))</script>")
        .await
        .expect("Failed to navigate");

    page.locator("#range")
        .fill("6")
        .await
        .expect("Failed to fill range");
    assert_eq!(
        page.eval::<String>("document.getElementById('range').value")
            .await
            .expect("Failed to read range"),
        "6"
    );
    assert_eq!(
        page.eval::<Vec<String>>("window.rangeEvents")
            .await
            .expect("Failed to read range events"),
        vec!["input", "change"]
    );
    assert!(page.locator("#range").fill("7").await.is_err());
    assert_eq!(
        page.eval::<String>("document.getElementById('range').value")
            .await
            .expect("Failed to read rejected range"),
        "6"
    );

    // fill must verify the value assigned before input/change handlers run,
    // not accept the handler's replacement value as its expected result.
    page.eval("document.getElementById('range').addEventListener('input', event => { event.target.value = '2'; }, { once: true })").discard()
        .await
        .expect("Failed to install range listener");
    assert!(page
        .with_action_defaults(
            eoka::ActionDefaults::default().with_timeout(Duration::from_millis(300))
        )
        .locator("#range")
        .fill("8")
        .await
        .is_err());
    assert_eq!(
        page.eval::<String>("document.getElementById('range').value")
            .await
            .expect("Failed to read listener-mutated range"),
        "2"
    );

    page.locator("#text")
        .fill("new text")
        .await
        .expect("Failed to fill text input");
    assert_eq!(
        page.eval::<String>("document.getElementById('text').value")
            .await
            .expect("Failed to read text input"),
        "new text"
    );

    browser.close().await.expect("Failed to close browser");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_upload_file() {
    let browser = support::pinned(|_| {})
        .await
        .expect("Failed to launch browser");
    let page = browser
        .new_page("about:blank")
        .await
        .expect("Failed to create page");

    page.goto(
        r#"data:text/html,
        <input type="file" id="upload">
        <script>
            window.filename = '';
            document.getElementById('upload').addEventListener('change', (e) => {
                window.filename = e.target.files[0]?.name || '';
            });
        </script>
    "#,
    )
    .await
    .expect("Failed to navigate");

    // Create a temp file
    let temp_dir = std::env::temp_dir();
    let temp_file = temp_dir.join("eoka_test_upload.txt");
    std::fs::write(&temp_file, "test content").expect("Failed to write temp file");

    // Upload the file
    page.locator("#upload")
        .upload([temp_file.to_str().unwrap()])
        .await
        .expect("Failed to upload file");

    // Check that the file was uploaded
    let filename: String = page
        .eval("window.filename")
        .await
        .expect("Failed to evaluate");
    assert_eq!(filename, "eoka_test_upload.txt");

    // Clean up
    std::fs::remove_file(&temp_file).ok();

    browser.close().await.expect("Failed to close browser");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_select_multiple() {
    let browser = support::pinned(|_| {})
        .await
        .expect("Failed to launch browser");
    let page = browser
        .new_page("about:blank")
        .await
        .expect("Failed to create page");

    page.goto(
        r#"data:text/html,
        <select id="tags" multiple>
            <option value="rust">Rust</option>
            <option value="async">Async</option>
            <option value="web">Web</option>
        </select>
    "#,
    )
    .await
    .expect("Failed to navigate");

    // Select multiple options
    page.locator("#tags")
        .select(["rust", "web"])
        .await
        .expect("Failed to select multiple");

    // Check selected values
    let selected: Vec<String> = page
        .eval("Array.from(document.getElementById('tags').selectedOptions).map(o => o.value)")
        .await
        .expect("Failed to evaluate");
    assert_eq!(selected, vec!["rust", "web"]);

    browser.close().await.expect("Failed to close browser");
}

// focus() is synchronous: an element that cannot take focus fails at once
// rather than waiting out the action deadline in verification.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn focus_on_an_element_that_cannot_take_focus_fails_at_once() {
    let browser = support::pinned(|_| {}).await.unwrap();
    let page = browser
        .new_page("data:text/html,<p id=p>text</p><p id=t tabindex=0>tab</p><input id=i>")
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let error = page.locator("#p").focus().await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::UnsupportedInput, "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    page.locator("#t").focus().await.unwrap();
    page.locator("#i").focus().await.unwrap();
    browser.close().await.unwrap();
}
