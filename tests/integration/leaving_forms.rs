//! Input that makes the page leave, and input to a page that is leaving.

use crate::support::{self, HttpFixture, Response};
use eoka::{
    Action, ActionOutcome, Browser, Destination, DialogResponse, ErrorCode, Evidence, Expectation,
};
use std::{
    future::IntoFuture,
    sync::{Arc, Mutex},
    time::Duration,
};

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

/// A form of several pages, each sent to the server, which answers `?LATE` ms
/// later with the next. `log` gets every value sent.
async fn wizard(log: Arc<Mutex<Vec<String>>>) -> HttpFixture {
    HttpFixture::start(move |request| {
        let log = log.clone();
        async move {
            let (path, late) = request.target.split_once('?').unwrap_or(("", "0"));
            let step: usize = path.trim_start_matches('/').parse().unwrap_or(9);
            if step > 1 && step < 9 {
                let sent = String::from_utf8_lossy(&request.body).into_owned();
                log.lock().unwrap().push(sent);
                tokio::time::sleep(Duration::from_millis(late.parse().unwrap())).await;
            }
            Response::html(&if step == 4 {
                "<p id=out>Finished</p>".to_owned()
            } else {
                format!(
                    "<form method=post action='/{}?{late}'><label>Answer <input name=v></label>\
                     <button>Next</button></form>",
                    step + 1
                )
            })
        }
    })
    .await
}

// Chrome starts to navigate a few ms after a form is submitted, and until
// then the old page takes input, which is lost with it.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn input_right_after_a_submit_goes_to_the_next_page() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let server = wizard(log.clone()).await;
    let browser = browser(eoka::Mode::Plain).await;
    let page = browser.new_blank_page().await.unwrap();
    for (late, enter) in [(0, false), (0, true), (300, false), (300, true)] {
        for _ in 0..3 {
            page.goto(format!("{}1?{late}", server.url)).await.unwrap();
            for value in ["a", "b", "c"] {
                page.locator("label:Answer").fill(value).await.unwrap();
                if enter {
                    page.act(Action::press_key("Enter")).await.unwrap();
                } else {
                    page.locator("role:button:Next").click().await.unwrap();
                }
            }
            page.wait_until(Expectation::text("#out", "Finished"))
                .await
                .unwrap();
            let sent = std::mem::take(&mut *log.lock().unwrap());
            assert_eq!(sent, ["v=a", "v=b", "v=c"], "{late} ms, Enter: {enter}");
        }
    }
    browser.close().await.unwrap();
}

// A navigation that is asked for need not replace the page: the next action
// then goes on with the page that stays.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn input_goes_on_when_the_page_stays_after_all() {
    let server = HttpFixture::start(|request| async move {
        let mut response = Response::html(match request.target.as_str() {
            "/" => {
                "<input id=f><form id=empty action=/empty method=post><button>x</button></form>\
                 <form id=file action=/file method=post><button>x</button></form>\
                 <div id=script><a href='javascript:void 0'>x</a></div>\
                 <div id=same><a href='#there'>x</a></div>\
                 <form id=framed action=/slow target=w><button>x</button></form>\
                 <div id=stop><button onclick=\"location='/slow';stop()\">x</button></div>\
                 <form id=ask action=/next method=post><button onclick=\"onbeforeunload=e=>{\
                 e.preventDefault();return 1}\">x</button></form><iframe name=w></iframe>"
            }
            "/next" => "<input id=f><p id=next>",
            _ => "<p>",
        });
        if request.target.starts_with("/empty") {
            response.status = "204 No Content";
            response.body.clear();
        }
        if request.target.starts_with("/file") {
            let attachment = "attachment; filename=a.txt".into();
            response
                .headers
                .push(("Content-Disposition".into(), attachment));
        }
        if request.target.starts_with("/slow") {
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
        response
    })
    .await;
    let browser = browser(eoka::Mode::Plain).await;
    let page = browser.new_blank_page().await.unwrap();
    page.goto(&server.url).await.unwrap();
    let press = |id: &str| page.locator(id).locator("a, button").click();
    for id in ["#empty", "#file", "#script", "#same", "#stop", "#framed"] {
        press(id).await.unwrap();
        let filled = page.locator("#f").fill(id).await;
        filled.unwrap_or_else(|error| panic!("{id}: {error}"));
        let shown = page.eval::<String>("document.querySelector('#f').value");
        assert_eq!(shown.await.unwrap(), id);
    }

    for (answer, value) in [
        (DialogResponse::Dismiss, "stayed"),
        (DialogResponse::Accept, "left"),
    ] {
        press("#ask").await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while page.dialog().is_none() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the page asks whether to leave");
        page.handle_dialog(answer).await.unwrap();
        page.locator("#f").fill(value).await.unwrap();
        let (shown, next): (String, bool) = page
            .eval("[document.querySelector('#f').value,!!document.querySelector('#next')]")
            .await
            .unwrap();
        assert_eq!((shown.as_str(), next), (value, value == "left"));
    }
    browser.close().await.unwrap();
}

/// The old page is busy when Chrome moves the tab to the other site's process,
/// as on a slow computer, so a check of the expectation is under way then.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_click_to_another_site_is_verified_when_the_old_page_is_busy() {
    let server = HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        Response::html(&if request.target == "/there" {
            "<p id=msg>Arrived</p>".to_owned()
        } else {
            format!(
                "<button onclick=\"setTimeout(()=>{{busy(500);\
                 location.href='http://b.test:{port}/there';busy(4000)}},50)\">Go</button>\
                 <script>function busy(ms){{for(const t=Date.now();Date.now()-t<ms;);}}</script>"
            )
        })
    })
    .await;
    let browser = browser(eoka::Mode::Plain).await;
    for destination in [Destination::Current, Destination::CurrentOrNew] {
        let page = browser.new_blank_page().await.unwrap();
        let url = format!("http://a.test:{}/", server.port());
        page.goto(&url).await.unwrap();
        let receipt = page
            .locator("button")
            .click()
            .destination(destination)
            .expect(Expectation::text("#msg", "Arrived"))
            .await
            .unwrap_or_else(|error| panic!("{destination:?}: {error}"));
        assert_eq!(receipt.verification, Some(Evidence::Text));
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_tab_that_closes_ends_the_wait_for_its_expectation() {
    let server = HttpFixture::html("<button>Go</button>").await;
    let browser = browser(eoka::Mode::Plain).await;
    let page = browser.new_page(&server.url).await.unwrap();
    let button = page.locator("button");
    let click = button
        .click()
        .destination(Destination::Current)
        .expect(Expectation::text("#msg", "Never"))
        .timeout(Duration::from_secs(120));
    let close = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        browser.close_tab(page.target_id()).await.unwrap();
        std::time::Instant::now()
    };
    let (error, closed) = futures_util::future::join(click.into_future(), close).await;
    let error = error.unwrap_err();
    assert_eq!(error.code(), ErrorCode::TargetClosed, "{error}");
    assert!(closed.elapsed() < Duration::from_secs(30));
    browser.close().await.unwrap();
}
