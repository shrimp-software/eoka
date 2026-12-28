//! Input that makes the page leave, and input to a page that is leaving.

use crate::support::{self, HttpFixture, Response};
use eoka::{ActionOutcome, Browser, ErrorCode, Evidence, Expectation};

/// Resolves `*.test` to this machine, at a person's pace or at machine speed.
async fn browser(mode: eoka::Mode) -> Browser {
    support::launch(|c| {
        c.mode = mode;
        c.launch.extra_args.extend([
            "--host-resolver-rules=MAP *.test 127.0.0.1".into(),
            "--no-proxy-server".into(),
        ]);
    })
    .await
}

// The page leaves with the last digit, so there is no value to read any more:
// the caller's expectation tells whether it worked.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_expectation_decides_when_the_filled_field_submits_its_form() {
    let server = HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        let sent = String::from_utf8_lossy(&request.body).replace("d=", "");
        let submits = "<script>const all=[...document.querySelectorAll('input')];\
            all.forEach((e,i)=>e.oninput=()=>{if(e.value&&all[i+1])all[i+1].focus();\
            if(all.map(e=>e.value).join('').length===4)f.submit()})</script>";
        let boxes = "<input name=d maxlength=1 size=1>".repeat(4);
        Response::html(&match (request.target.as_str(), sent.as_str()) {
            ("/field", "") => format!("<form id=f method=post><input name=d></form>{submits}"),
            ("/boxes", "") => format!("<form id=f method=post>{boxes}</form>{submits}"),
            ("/framed", _) => format!(
                "<p id=msg></p><iframe src=http://b.test:{port}/inner></iframe><script>\
                 onmessage=()=>{{document.querySelector('iframe').remove();msg.textContent='Verified'}}</script>"
            ),
            ("/inner", _) => "<input oninput=\"if(value.length===4)parent.postMessage(1,'*')\">".into(),
            (_, "1234" | "1&2&3&4") => "<p id=msg>Verified</p>".into(),
            _ => "<p id=msg>Wrong</p>".into(),
        })
    })
    .await;
    let browser = browser(eoka::Mode::default()).await;
    let page = browser.new_blank_page().await.unwrap();
    let verified = || Expectation::text("#msg", "Verified");
    for path in ["field", "boxes", "framed"] {
        let url = format!("http://a.test:{}/{path}", server.port());
        page.goto(&url).await.unwrap();
        let field = page.locator("input").first();
        let receipt = field.fill("1234").expect(verified()).await;
        let receipt = receipt.unwrap_or_else(|error| panic!("{path}: {error}"));
        assert_eq!(receipt.outcome, ActionOutcome::VerifiedComplete, "{path}");
        assert_eq!(receipt.verification, Some(Evidence::Text), "{path}");
    }
    let url = format!("http://a.test:{}/field", server.port());
    page.goto(&url).await.unwrap();
    // A slow Chrome may still answer from the page that is leaving.
    if let Err(error) = page.locator("input").fill("1234").await {
        assert_eq!(error.code(), ErrorCode::TargetStale, "{error}");
    }
    browser.close().await.unwrap();
}

// submit() focuses its target and presses Enter, which a form cannot take. A
// field that cannot take the focus yet is waited for as before.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn submit_of_an_element_that_never_takes_focus_fails_at_once() {
    let server = HttpFixture::html(
        "<form id=f onsubmit=\"msg.textContent='Sent';return false\"><div id=d>text</div>\
         <div id=wrap inert><input id=i></div></form><p id=msg></p>",
    )
    .await;
    let browser = browser(eoka::Mode::Plain).await;
    let page = browser.new_blank_page().await.unwrap();
    page.goto(&server.url).await.unwrap();
    for target in ["form", "#d"] {
        let error = page.locator(target).submit().await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::UnsupportedInput, "{error}");
        let receipt = error.receipt().unwrap();
        assert_eq!(receipt.outcome, ActionOutcome::NotDispatched, "{target}");
    }
    page.eval("setTimeout(()=>{document.querySelector('#wrap').inert=false},300)")
        .discard()
        .await
        .unwrap();
    let sent = Expectation::text("#msg", "Sent");
    page.locator("#i").submit().expect(sent).await.unwrap();
    browser.close().await.unwrap();
}
