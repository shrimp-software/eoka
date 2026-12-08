use serde_json::{json, Value};

async fn probe(label: &str, events: &[Value]) {
    let browser = crate::support::launch(|_| {}).await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval(r#"document.body.innerHTML='<input id="field" type="search">';window.marker=1;document.querySelector('#field').focus();"#).no_await().discard().await.unwrap();
    for event in events {
        let r: Result<Value, _> = page.session().send("Input.dispatchKeyEvent", event).await;
        eprintln!("{label}: sent {event} -> {r:?}");
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let state: Result<Value, _> = page.eval("({href: location.href, marker: typeof window.marker, field: document.querySelector('#field')?.value ?? null, body: document.body?.innerHTML.slice(0,200)})").no_await().await;
    eprintln!("{label}: RESULT {state:?}");
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "debug"]
async fn mac_shift_probe() {
    probe("shift-native16", &[json!({"type":"rawKeyDown","key":"Shift","code":"ShiftLeft","windowsVirtualKeyCode":16,"nativeVirtualKeyCode":16,"modifiers":8})]).await;
    probe("shift-nonative", &[json!({"type":"rawKeyDown","key":"Shift","code":"ShiftLeft","windowsVirtualKeyCode":16,"modifiers":8})]).await;
    probe("shift-mac56", &[json!({"type":"rawKeyDown","key":"Shift","code":"ShiftLeft","windowsVirtualKeyCode":16,"nativeVirtualKeyCode":56,"modifiers":8})]).await;
    probe("shift-keydown16", &[json!({"type":"keyDown","key":"Shift","code":"ShiftLeft","windowsVirtualKeyCode":16,"nativeVirtualKeyCode":16,"modifiers":8})]).await;
    probe("o-native79", &[json!({"type":"keyDown","key":"o","code":"KeyO","text":"o","unmodifiedText":"o","windowsVirtualKeyCode":79,"nativeVirtualKeyCode":79})]).await;
    probe("O-shift-native79", &[json!({"type":"keyDown","key":"O","code":"KeyO","text":"O","unmodifiedText":"o","windowsVirtualKeyCode":79,"nativeVirtualKeyCode":79,"modifiers":8})]).await;
    probe("A-shift-native65", &[json!({"type":"keyDown","key":"A","code":"KeyA","text":"A","unmodifiedText":"a","windowsVirtualKeyCode":65,"nativeVirtualKeyCode":65,"modifiers":8})]).await;
    probe("A-shift-nonative", &[json!({"type":"keyDown","key":"A","code":"KeyA","text":"A","unmodifiedText":"a","windowsVirtualKeyCode":65,"modifiers":8})]).await;
}
