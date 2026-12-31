use crate::support::{self, HttpFixture, Response};
use eoka::{Action, ActionOptions, DispatchState, ErrorCode, Evidence, Expectation};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Semaphore;

// States that load once a country is chosen, by value, by label and as several
// values, also when the page puts a new drop-down in the place of the old one.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn select_waits_for_options_that_load_later() {
    const STATES: &str = "<option value=ca>California<option value=ny>New York";
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    for (attributes, late) in [
        ("", "s.innerHTML=o"),
        ("", "s.outerHTML='<select id=s>'+o+'</select>'"),
        ("multiple", "s.innerHTML=o"),
    ] {
        for by_label in [false, true] {
            page.eval(&format!(
                "document.body.innerHTML='<select id=s {attributes}><option>Pick a country first</select>';\
                 setTimeout(()=>{{const s=document.querySelector('#s'),o='{STATES}';{late}}},400)"
            ))
            .discard()
            .await
            .unwrap();
            let states = page.locator("#s");
            let wanted: &[&str] = match (attributes, by_label) {
                ("multiple", true) => &["California", "New York"],
                ("multiple", false) => &["ca", "ny"],
                (_, true) => &["New York"],
                (_, false) => &["ny"],
            };
            let call = if by_label {
                states.select_by_label(wanted.iter().copied())
            } else {
                states.select(wanted.iter().copied())
            };
            let receipt = call.await.unwrap();
            assert_eq!(receipt.verification, Some(eoka::Evidence::Selected));
            let selected: Vec<String> = page
                .eval("Array.from(document.querySelector('#s').selectedOptions,o=>o.value)")
                .await
                .unwrap();
            let expected: &[&str] = if attributes == "multiple" {
                &["ca", "ny"]
            } else {
                &["ny"]
            };
            assert_eq!(selected, expected, "{late}, by label: {by_label}");
        }
    }
    browser.close().await.unwrap();
}

// Until the document has loaded, more options may come, as a target may.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn select_waits_longer_for_an_option_while_the_page_loads() {
    let stuck = Arc::new(Semaphore::new(0));
    let gate = stuck.clone();
    let server = support::HttpFixture::start(move |request| {
        let gate = gate.clone();
        async move {
            if request.target == "/stuck.png" {
                let mut response = support::Response::html("late");
                response.body_gate = Some(gate);
                return response;
            }
            support::Response::html(
                "<select id=s><option>Pick</select><img src=/stuck.png>\
                 <script>setTimeout(()=>s.innerHTML='<option value=ny>New York',1500)</script>",
            )
        }
    })
    .await;
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.goto(&server.url).await.unwrap();
    let options = ActionOptions::default().with_missing_target(Duration::from_millis(100));
    page.locator("#s")
        .select(["ny"])
        .options(options)
        .await
        .unwrap();
    stuck.add_permits(1);
    browser.close().await.unwrap();
}

// The wait for an option is the wait for a missing target: it ends with the
// error that lists the options, and only when more options could help.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn select_gives_up_on_a_missing_option_like_on_a_missing_target() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<select id=s><option value=r>Red<option value=g disabled>Green<option value=1>Blue<option value=2>Blue</select><input id=i>'")
        .discard()
        .await
        .unwrap();
    // Any wait here would end as `action_timeout` instead.
    let endless = || {
        ActionOptions::default()
            .with_missing_target(Duration::from_secs(600))
            .with_timeout(Duration::from_secs(10))
    };
    for (call, code) in [
        (
            page.locator("#s").select_by_label(["Blue"]),
            "target_unavailable",
        ),
        (
            page.locator("#s").select(["r", "missing"]),
            "target_unavailable",
        ),
        (page.locator("#i").select(["r"]), "unsupported_input"),
    ] {
        let error = call.options(endless()).await.unwrap_err();
        assert_eq!(error.code(), code, "{error}");
    }
    let error = page.locator("#s").select(["x"]).await.unwrap_err();
    assert!(error.to_string().contains("the value \"x\""), "{error}");

    let missing =
        |options: ActionOptions| page.locator("#s").select_by_label(["Rde"]).options(options);
    let started = std::time::Instant::now();
    let error = missing(endless().with_missing_target(Duration::from_millis(300)))
        .await
        .unwrap_err();
    assert!(started.elapsed() >= Duration::from_millis(300), "{error}");
    let expected = "no enabled option has the label \"Rde\"; options: Red, Blue, Blue";
    assert_eq!(error.code(), "target_unavailable", "{error}");
    assert!(error.to_string().contains(expected), "{error}");
    let receipt = error.receipt().unwrap();
    assert_eq!(receipt.dispatch, DispatchState::NotSent);

    let error = missing(endless().fail_fast()).await.unwrap_err();
    assert_eq!(error.code(), "target_unavailable", "{error}");

    // The action's own deadline ends it too, and still says what is there.
    let error = missing(endless().with_timeout(Duration::from_secs(1)))
        .await
        .unwrap_err();
    assert_eq!(error.code(), "action_timeout", "{error}");
    assert!(error.to_string().contains(expected), "{error}");
    browser.close().await.unwrap();
}

// Labels were looked up one call at a time over all options: 5,000 took 18 s,
// and this many ran out of the action's 30 s.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn selecting_every_option_of_a_long_list_by_label_is_quick() {
    let browser = support::launch(|_| {}).await;
    let page = browser
        .new_page(
            "data:text/html,<select id=s multiple></select><script>for(let i=0;i<12000;i++)s.append(new Option('Option '+i,'v'+i))</script>",
        )
        .await
        .unwrap();
    let labels = (0..12_000).map(|i| format!("Option {i}"));
    page.locator("#s").select_by_label(labels).await.unwrap();
    let picked: usize = page.eval("s.selectedOptions.length").await.unwrap();
    assert_eq!(picked, 12_000);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn several_labels_match_as_one_does() {
    let browser = support::launch(|_| {}).await;
    let page = browser
        .new_page(
            "data:text/html,<select id=s multiple><option value=a>One<option value=One disabled>Off<option value=b> Two <option value=c>Twin<option value=d>Twin<option value=Two>Three<optgroup disabled><option value=e>Grouped</optgroup></select>",
        )
        .await
        .unwrap();
    let select = |entries: &[&str], by| {
        page.act(eoka::Action::Select {
            target: eoka::LocatorSpec::css("#s"),
            values: entries.iter().map(|entry| (*entry).to_owned()).collect(),
            by,
        })
    };
    let picked = "Array.from(s.selectedOptions,o=>o.value).join()";
    select(&["Two", "One"], eoka::OptionMatch::Label)
        .await
        .unwrap();
    assert_eq!(page.eval::<String>(picked).await.unwrap(), "a,b");
    // An enabled option's value wins over another's label.
    select(&["Two", "One"], eoka::OptionMatch::ValueOrLabel)
        .await
        .unwrap();
    assert_eq!(page.eval::<String>(picked).await.unwrap(), "a,Two");
    for (entry, why) in [
        ("Twin", "2 enabled options have the label \"Twin\""),
        ("Off", "no enabled option has the label \"Off\""),
        ("Grouped", "no enabled option has the label \"Grouped\""),
    ] {
        let error = select(&["One", entry], eoka::OptionMatch::Label)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(why), "{error}");
    }
    assert_eq!(page.eval::<String>(picked).await.unwrap(), "a,Two");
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

// Chrome keeps the release of the Enter that picks an option from the page. A
// calendar such as flatpickr's takes one for the end of typing a year, and
// reads the month's value as the year.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn select_sends_the_page_no_key_of_its_popup() {
    let browser = support::pinned(|_| {}).await.unwrap();
    let page = browser
        .new_page(
            "data:text/html,<div id=nav><select id=month><option value=6>July<option value=7>August<option value=8>September</select>\
             <output id=year>2026</output><output id=shown></output></div>\
             <script>window.keys=[];\
             nav.addEventListener('keyup',e=>{if(e.key==='Enter')year.value=1900+Number(e.target.value)});\
             month.addEventListener('change',()=>shown.value=month.value);\
             for(const t of ['keydown','keypress','keyup'])document.addEventListener(t,e=>keys.push(t+e.key),true)</script>",
        )
        .await
        .unwrap();
    for (label, value) in [("August", "7"), ("September", "8"), ("July", "6")] {
        page.locator("#month")
            .select_by_label([label])
            .await
            .unwrap();
        let state: serde_json::Value = page
            .eval("[month.value, shown.value, year.value, keys]")
            .await
            .unwrap();
        assert_eq!(state, serde_json::json!([value, value, "2026", []]));
    }
    // The next Enter is a whole key press again.
    page.eval("{ const b = document.createElement('button'); b.id = 'b'; document.body.append(b); b.focus() }")
        .discard()
        .await
        .unwrap();
    page.act(eoka::Action::press_key("Enter")).await.unwrap();
    assert_eq!(
        page.eval::<Vec<String>>("keys").await.unwrap(),
        ["keydownEnter", "keypressEnter", "keyupEnter"]
    );
    browser.close().await.unwrap();
}

/// Closes the open popup of `page` as its `at`th input goes out: by a click in
/// `other`, a window of its own, or else by a script of the page.
struct ClosePopup {
    at: usize,
    sent: std::sync::atomic::AtomicUsize,
    page: eoka::Page,
    other: Option<eoka::Page>,
}

impl eoka::DispatchObserver for ClosePopup {
    fn before_dispatch(&self, phase: eoka::DispatchPhase) -> eoka::ObserverFuture<'_> {
        Box::pin(async move {
            let input = phase == eoka::DispatchPhase::Input;
            if input && self.sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == self.at {
                match &self.other {
                    Some(other) => other.locator("#b").click().await.map(drop)?,
                    None => self.page.eval("t.blur()").discard().await?,
                }
            }
            Ok(())
        })
    }
}

async fn select_as_its_popup_closes(headless: bool) {
    let browser = support::pinned(|config| config.launch.headless = headless)
        .await
        .unwrap();
    let context = browser.new_context().await.unwrap();
    let page = browser.new_blank_page().await.unwrap();
    let other = context
        .new_page("data:text/html,<button id=b>b</button>")
        .await
        .unwrap();
    // The press, its release, then two events for each of four arrows and one
    // for the Enter. A popup that closes before the Enter is on "e" already.
    for at in 2..11 {
        page.goto(
            "data:text/html,<form onsubmit='log.push([`submit`]);return false'><select id=t>\
             <option>a<option>b<option>c<option>d<option>e<option>f</select><button>Go</button></form>\
             <script>window.log=[];for(const k of ['input','change','keydown','keyup'])\
             document.addEventListener(k,e=>log.push([k,t.value,e.key||'']),true)</script>",
        )
        .await
        .unwrap();
        let mut options = ActionOptions::default();
        options.observer = Some(Arc::new(ClosePopup {
            at,
            sent: Default::default(),
            page: page.clone(),
            other: (!headless).then(|| other.clone()),
        }));
        let receipt = page.locator("#t").select(["e"]).options(options);
        assert_eq!(
            receipt.await.unwrap().outcome,
            eoka::ActionOutcome::VerifiedComplete
        );
        let log: serde_json::Value = page.eval("log").await.unwrap();
        assert_eq!(
            log,
            serde_json::json!([["input", "e", ""], ["change", "e", ""]]),
            "closed at input {at}"
        );
        // The next key is the page's again.
        page.eval("t.focus()").discard().await.unwrap();
        page.act(Action::press_key("ArrowDown")).await.unwrap();
        // It chooses the next option, but on macOS it opens the list.
        assert_eq!(
            page.eval::<Vec<String>>("log[2]").await.unwrap(),
            ["keydown", "e", "ArrowDown"]
        );
    }
    browser.close().await.unwrap();
}

// A click in another window closes a popup, and the arrows left chose one option
// after another in the closed list, each with its own `change`.
#[tokio::test]
#[ignore = "requires headed Chrome and DISPLAY"]
async fn select_reports_no_other_option_when_another_window_closes_its_popup() {
    select_as_its_popup_closes(false).await;
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn select_reports_no_other_option_when_the_page_closes_its_popup() {
    select_as_its_popup_closes(true).await;
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn test_fill_range_dispatches_events_and_rejects_invalid_values() {
    let browser = support::pinned(|_| {})
        .await
        .expect("Failed to launch browser");
    let page = browser
        .new_page(r"data:text/html,<input id='range' type='range' min='0' max='10' step='2' value='2'><script>window.rangeEvents=[];const range=document.getElementById('range');for(const type of ['input','change'])range.addEventListener(type,()=>window.rangeEvents.push(type))</script>")
        .await
        .expect("Failed to create page");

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
        .with_action_defaults(eoka::ActionDefaults::default().with_timeout(Duration::from_secs(2)))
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

    browser.close().await.expect("Failed to close browser");
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn fill_sets_a_color_input_and_refuses_what_it_cannot_show() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<input id=c type=color value=#112233>';window.events=[];for(const e of ['input','change'])document.querySelector('#c').addEventListener(e,()=>events.push(e+c.value))")
        .discard()
        .await
        .unwrap();
    let color = page.locator("#c");
    let receipt = color.fill("#FF8800").strict().await.unwrap();
    assert_eq!(receipt.verification, Some(eoka::Evidence::Value));
    let receipt = color.fill("#ff8800").strict().await.unwrap();
    assert!(receipt.already_satisfied);
    for value in ["", "red", "#f80", "ff8800", "#ff88000", "#ff8800\n"] {
        let error = color.fill(value).await.unwrap_err();
        assert_eq!(error.code(), "invalid_input_value", "{value:?}: {error}");
        assert!(error.to_string().contains("#rrggbb"), "{error}");
    }
    let error = color.type_text("#00ff00").await.unwrap_err();
    assert_eq!(error.code(), "unsupported_input", "{error}");
    let events: Vec<String> = page.eval("window.events").await.unwrap();
    assert_eq!(events, ["input#ff8800", "change#ff8800"]);
    browser.close().await.unwrap();
}

struct AllowAll;

impl eoka::DispatchObserver for AllowAll {
    fn before_dispatch(&self, _: eoka::DispatchPhase) -> eoka::ObserverFuture<'_> {
        Box::pin(async {
            tokio::task::yield_now().await;
            Ok(())
        })
    }
}

/// Puts the names and sizes of the files a page took into `window.took`.
const TAKE: &str =
    "window.took=[];const take=i=>took.push(...Array.from(i.files,f=>f.name+':'+f.size))";

// Upload widgets empty or replace their input as soon as they have its files.
// That read as a failed upload, and a retry uploaded the files twice.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_upload_the_page_takes_out_of_its_input_succeeds() {
    let dir = support::Directory::new();
    let files = [dir.0.join("a.txt"), dir.0.join("b.txt")];
    std::fs::write(&files[0], "test").unwrap();
    std::fs::write(&files[1], "content").unwrap();
    let browser = support::browser().await;
    for script in [
            "f.onchange=()=>{take(f);f.value=''}",
            "f.onchange=()=>{take(f);f.replaceWith(f.cloneNode())}",
            "f.onchange=()=>{take(f);f.remove()}",
            "document.addEventListener('input',()=>{take(f);f.value=''},true)",
            "const h=document.body.appendChild(document.createElement('div'));h.attachShadow({mode:'closed'}).append(f);f.onchange=()=>{take(f);f.value=''}",
            "f.onchange=()=>take(f)",
        ] {
            let page = browser.new_blank_page().await.unwrap();
            let setup = format!(
                "document.body.innerHTML='<input type=file id=f multiple>';const f=document.querySelector('#f');{TAKE};{script}"
            );
            page.eval(&setup).discard().await.unwrap();
            let mut options = eoka::ActionOptions::default();
            if script.contains("replaceWith") {
                options.observer = Some(std::sync::Arc::new(AllowAll));
            }
            let upload = page.locator("#f").upload(&files).options(options);
            let receipt = upload.await.unwrap();
            assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
            let took: Vec<String> = page.eval("window.took").await.unwrap();
            assert_eq!(took, ["a.txt:4", "b.txt:7"], "{script}");
        }
    browser.close().await.unwrap();
}

// The new document often replaced the input before the check could read it.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_upload_that_submits_its_form_at_once_succeeds() {
    let dir = support::Directory::new();
    let file = dir.0.join("a.txt");
    std::fs::write(&file, "test").unwrap();
    let fixture = support::HttpFixture::html(
        "<form method=post enctype=multipart/form-data><input type=file id=f name=f onchange='this.form.submit()'></form>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    for round in 0..20 {
        // An observed action asks nothing more until the page has the files.
        let mut options = eoka::ActionOptions::default();
        if round % 2 == 1 {
            options.observer = Some(std::sync::Arc::new(AllowAll));
        }
        let upload = page.locator("#f").upload([&file]).options(options);
        let receipt = upload.await.unwrap();
        assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
        page.goto(&fixture.url).await.unwrap();
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_upload_that_cannot_be_proven_is_not_reported_as_done() {
    let dir = support::Directory::new();
    let file = dir.0.join("a.txt");
    std::fs::write(&file, "test").unwrap();
    let browser = support::launch(|_| {}).await;
    let page = browser.new_blank_page().await.unwrap();
    let set = async |html: &str, script: &str| {
        let setup = format!("document.body.innerHTML=`{html}`;{script}");
        page.eval(&setup).discard().await.unwrap();
    };
    let upload = |target: &str, files: &[&std::path::PathBuf]| {
        page.locator(target)
            .upload(files)
            .timeout(std::time::Duration::from_secs(3))
    };

    // One file too many: nothing is sent.
    set("<input type=file id=f>", "").await;
    let error = upload("#f", &[&file, &file]).await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::UnsupportedInput);

    // Synthetic events and the files of an earlier upload prove nothing.
    set(
        "<input type=file id=f>",
        "addEventListener('input',e=>{if(!e.isTrusted)return;e.target.value='';e.target.dispatchEvent(new Event('input',{bubbles:true}))},true)",
    )
    .await;
    let error = upload("#f", &[&file]).await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::ActionTimeout);
    let receipt = error.receipt().unwrap();
    assert_eq!(receipt.outcome, eoka::ActionOutcome::OutcomeUnknown);

    // The files are heard of before the page drops the document of the input.
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<iframe id=i></iframe>';const d=document.querySelector('#i').contentDocument;d.body.innerHTML='<input type=file id=f>';d.querySelector('#f').onchange=()=>document.querySelector('#i').remove()")
        .discard()
        .await
        .unwrap();
    let receipt = page.locator("#f").upload([&file]).await.unwrap();
    assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
    browser.close().await.unwrap();
}

// A site checks the name, and the file behind a link may have no ending at all.
#[cfg(unix)]
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_upload_of_a_link_keeps_the_name_of_the_link() {
    let dir = support::Directory::new();
    let link = dir.0.join("photo.png");
    std::fs::write(dir.0.join("blob-7f3a"), "test").unwrap();
    std::os::unix::fs::symlink("blob-7f3a", &link).unwrap();
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval(&format!(
        "document.body.innerHTML='<input type=file id=f>';const f=document.querySelector('#f');{TAKE};f.onchange=async()=>{{take(f);took.push(await f.files[0].text())}}"
    ))
    .discard()
    .await
    .unwrap();
    page.locator("#f").upload([&link]).await.unwrap();
    page.wait_until(eoka::Expectation::value("#f", "C:\\fakepath\\photo.png"))
        .await
        .unwrap();
    let took: Vec<String> = page
        .eval("new Promise(done=>{const look=()=>took.length>1?done(took):setTimeout(look,5);look()})")
        .await
        .unwrap();
    assert_eq!(took, ["photo.png:4", "test"]);
    browser.close().await.unwrap();
}

/// Replaces the file input as eoka is about to send it the files.
struct Redraw(eoka::Page);

impl eoka::DispatchObserver for Redraw {
    fn before_dispatch(&self, _: eoka::DispatchPhase) -> eoka::ObserverFuture<'_> {
        Box::pin(async {
            let redraw = "document.body.innerHTML=document.body.innerHTML";
            self.0.eval(redraw).discard().await?;
            Ok(())
        })
    }
}

// The files went to an input that was no longer in the page, and it was
// reported as done.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_upload_to_an_input_the_page_just_replaced_is_not_reported_as_done() {
    let dir = support::Directory::new();
    let file = dir.0.join("a.txt");
    std::fs::write(&file, "test").unwrap();
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<input type=file id=f>'")
        .discard()
        .await
        .unwrap();
    let mut options = eoka::ActionOptions::default();
    options.observer = Some(std::sync::Arc::new(Redraw(page.clone())));
    let upload = page.locator("#f").upload([&file]).options(options);
    let error = upload.await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::TargetStale);
    let held: u32 = page
        .eval("document.querySelector('#f').files.length")
        .await
        .unwrap();
    assert_eq!(held, 0);

    // The page hears of the files all the same if it listens to the old input.
    let setup = format!(
        "document.body.innerHTML='<input type=file id=f>';const f=document.querySelector('#f');{TAKE};f.onchange=()=>take(f)"
    );
    page.eval(&setup).discard().await.unwrap();
    let mut options = eoka::ActionOptions::default();
    options.observer = Some(std::sync::Arc::new(Redraw(page.clone())));
    let upload = page.locator("#f").upload([&file]).options(options);
    let receipt = upload.await.unwrap();
    assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
    let took: Vec<String> = page.eval("window.took").await.unwrap();
    assert_eq!(took, ["a.txt:4"]);
    browser.close().await.unwrap();
}

// Pages hide the file input and style its label as a button.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_label_finds_the_hidden_file_input_it_stands_for() {
    let dir = support::Directory::new();
    let file = dir.0.join("a.txt");
    std::fs::write(&file, "test").unwrap();
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    for html in [
        "<label>Choose photo<input type=file id=f style=display:none></label>",
        "<label for=f>Choose photo</label><input type=file id=f hidden>",
        "<div id=h></div>",
    ] {
        let script = format!(
            "document.body.innerHTML=`{html}`;const h=document.querySelector('#h');if(h){{h.attachShadow({{mode:'closed'}}).innerHTML='<label for=f>Choose photo</label><input type=file id=f hidden>'}}"
        );
        page.eval(&format!("{{{script}}}")).discard().await.unwrap();
        let upload = page.locator("label:Choose photo").upload([&file]);
        let receipt = upload.await.unwrap();
        assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
    }
    // A control that shows comes first, and other hidden ones stay unseen.
    page.eval("document.body.innerHTML='<input type=file aria-label=Photo hidden><input id=t aria-label=Photo><input aria-label=Name hidden>'")
        .discard()
        .await
        .unwrap();
    page.locator("label:Photo").fill("x").await.unwrap();
    assert!(!page.locator("label:Name").exists().await.unwrap());
    // Only an upload has a use for it.
    let photo = page.locator("label:Photo");
    page.eval("document.body.innerHTML='<label>Photo<input type=file hidden></label>'.repeat(2)")
        .discard()
        .await
        .unwrap();
    assert_eq!(photo.count().await.unwrap(), 0);
    let gone = eoka::Expectation::hidden("label:Photo");
    page.wait_until(gone).await.unwrap();
    // The field that comes later is the one to fill.
    page.eval("{document.body.innerHTML='<label>Photo<input type=file hidden></label><p id=p></p>';setTimeout(()=>{document.querySelector('#p').innerHTML='<label>Photo<input id=t></label>'},300)}")
        .discard()
        .await
        .unwrap();
    photo.fill("x").await.unwrap();
    browser.close().await.unwrap();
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

// Chrome ignores a script's focus() in a sandboxed iframe until the frame has
// the focus or a user gesture. Only such a frame gets a gesture: the page can
// see one.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn fields_in_sandboxed_iframes_are_filled_and_typed_into() {
    const FIELD: &str =
        "<input id=i><script>window.used=()=>navigator.userActivation.hasBeenActive;\
        onmessage=e=>e.source.postMessage(used(),'*')</script>";
    let server = support::HttpFixture::start(|request| async move {
        support::Response::html(&if request.target.starts_with("/field") {
            FIELD.replace(
                "id=i",
                &format!(
                    "id=i value='{}'",
                    request
                        .target
                        .split_once('?')
                        .map_or("", |(_, value)| value)
                ),
            )
        } else {
            let port = request.headers["host"].rsplit(':').next().unwrap();
            let frame = |id: &str, sandbox: &str| {
                format!(
                    "<iframe id={id} {sandbox} height=60 src=http://b.test:{port}/field></iframe>"
                )
            };
            let sandbox = "sandbox='allow-scripts allow-forms'";
            format!(
                "<input id=top>{}{}{}{}",
                frame("card", sandbox),
                frame("code", sandbox),
                frame("held", sandbox).replace("/field", "/field?12"),
                frame("open", "")
            )
        })
    })
    .await;
    let browser = support::launch(|c| {
        c.mode = eoka::Mode::Plain;
        c.launch.extra_args.extend([
            "--host-resolver-rules=MAP *.test 127.0.0.1".into(),
            "--no-proxy-server".into(),
        ]);
    })
    .await;
    let page = browser.new_blank_page().await.unwrap();
    page.goto(format!("http://a.test:{}/", server.port()))
        .await
        .unwrap();
    let field = |frame: &str| page.locator(frame).locator("#i");

    // A frame without a sandbox takes the focus, and no gesture is seen.
    field("#open").focus().await.unwrap();
    let activated: bool = page
        .eval(
            "new Promise(r=>{onmessage=e=>r(e.data||navigator.userActivation.hasBeenActive);\
             document.querySelector('#open').contentWindow.postMessage(1,'*')})",
        )
        .await
        .unwrap();
    assert!(!activated);

    field("#card").fill("4242").await.unwrap();
    field("#code").type_text("12").await.unwrap();
    page.locator("#top").focus().await.unwrap();
    // Its document still names the field, but no longer has the focus.
    field("#card").fill("5555").await.unwrap();
    field("#code").type_text("34").await.unwrap();
    page.locator("#top").focus().await.unwrap();
    // One that never had the focus, with text of its own.
    field("#held").type_text("56").await.unwrap();
    for (frame, value) in [("#card", "5555"), ("#code", "1234"), ("#held", "1256")] {
        let field = field(frame).element().await.unwrap();
        assert_eq!(field.value().await.unwrap(), value, "{frame}");
    }
    browser.close().await.unwrap();
}

/// What the page sent to `/log`, in order; `form.log` in the page's scripts
/// sends it. Everything else gets `html`.
async fn logging(html: &'static str) -> (HttpFixture, Log) {
    let log = Log::default();
    let sent = log.clone();
    let server = HttpFixture::start(move |request| {
        let sent = sent.clone();
        async move {
            if request.target == "/log" {
                let text = String::from_utf8_lossy(&request.body).into_owned();
                sent.lock().unwrap().push(text);
            }
            Response::html(&format!(
                "<script>let queue=Promise.resolve();const send=text=>queue=queue.then(()=>\
                 fetch('/log',{{method:'POST',body:text}}))</script>{html}"
            ))
        }
    })
    .await;
    (server, log)
}

type Log = Arc<Mutex<Vec<String>>>;

/// What the server got, once it has `last`: requests may still be under way.
async fn received(log: &Log, last: &str) -> Vec<String> {
    let arrived = async {
        while !log.lock().unwrap().iter().any(|text| text == last) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let arrived = tokio::time::timeout(Duration::from_secs(20), arrived).await;
    let sent = std::mem::take(&mut *log.lock().unwrap());
    assert!(arrived.is_ok(), "{last} never came: {sent:?}");
    sent
}

// A "sort by" list. The page leaves at once or a little later, which it does
// several times because it once took luck to see the choice in time.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_choice_that_submits_its_form_is_made_once_and_reported() {
    let log = Log::default();
    let sent = log.clone();
    let server = HttpFixture::start(move |request| {
        let sent = sent.clone();
        async move {
            let choice = String::from_utf8_lossy(&request.body).into_owned();
            if !choice.is_empty() {
                sent.lock().unwrap().push(choice.clone());
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Response::html(&format!(
                "<form method=post><select name=by onchange=form.submit()>\
                 <option value=name>Name<option value=price>Price</select></form><p id=out>{choice}</p>"
            ))
        }
    })
    .await;
    // The form may go before, during or after the read of the choice: several
    // tries, at both paces.
    for mode in [eoka::Mode::Plain, eoka::Mode::default()] {
        let browser = support::launch(|c| c.mode = mode).await;
        let page = browser.new_blank_page().await.unwrap();
        for _ in 0..8 {
            page.goto(&server.url).await.unwrap();
            let receipt = page.locator("select").select(["price"]).await.unwrap();
            assert_eq!(receipt.verification, Some(eoka::Evidence::Selected));
            page.wait_until(eoka::Expectation::text("#out", "by=price"))
                .await
                .unwrap();
            assert_eq!(received(&log, "by=price").await, ["by=price"]);
        }
        browser.close().await.unwrap();
    }
}

// The month list of a calendar: the page draws the whole calendar anew for
// each choice, or, in the last case, throws the choice away with it.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_choice_that_replaces_its_drop_down_is_made_once() {
    let (server, log) = logging(
        "<div id=box></div><script>let month='1';const draw=()=>{\
         box.innerHTML='<select><option value=1>Jan<option value=2>Feb<option value=3>Mar</select>';\
         const list=box.firstChild;list.value=month;list.onchange=()=>{send(list.value);\
         if(list.value==='3')list.value=month;else month=list.value;draw()}};draw()</script>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let list = page.locator("select");
    list.select(["2"]).await.unwrap();
    list.select(["1"]).await.unwrap();
    list.select(["2"]).await.unwrap();
    let error = list.select(["3"]).await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::TargetStale, "{error}");
    let shown: String = page.eval("month+box.firstChild.value").await.unwrap();
    assert_eq!(shown, "22");
    assert_eq!(received(&log, "3").await, ["2", "1", "2", "3"]);
    browser.close().await.unwrap();
}

// The press takes the focus from the text field, for whose change the page
// draws the form anew: nothing has been chosen yet. A page that does so at
// every press is not pressed for ever.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_drop_down_replaced_as_it_is_pressed_is_chosen_from_once() {
    let (server, log) = logging(
        "<div id=box></div><script>const held={name:'',size:'s'};let size,always=false;const draw=()=>{\
         box.innerHTML='<input><select><option value=s>S<option value=m>M<option value=l>L</select>';\
         const name=box.children[0];size=box.children[1];name.value=held.name;size.value=held.size;\
         name.onchange=()=>{held.name=name.value;send(held.name);draw()};\
         size.onchange=()=>{held.size=size.value;send(held.size)};\
         size.onmousedown=()=>{if(always){send('pressed');draw()}}};draw()</script>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.locator("input").fill("Ada").await.unwrap();
    page.locator("select").select(["l"]).await.unwrap();
    let shown: String = page.eval("size.value+held.size").await.unwrap();
    assert_eq!(shown, "ll");
    // macOS assigns the option without a press, so the text keeps the focus.
    let pressed = !cfg!(target_os = "macos");
    let sent = if pressed { &["Ada", "l"][..] } else { &["l"] };
    assert_eq!(received(&log, "l").await, sent);
    if pressed {
        page.eval("always=true").discard().await.unwrap();
        let error = page.locator("select").select(["m"]).await.unwrap_err();
        assert_eq!(error.code(), eoka::ErrorCode::TargetStale, "{error}");
        page.eval("send('end')").discard().await.unwrap();
        assert_eq!(received(&log, "end").await, ["pressed", "pressed", "end"]);
    }
    browser.close().await.unwrap();
}

// Ext JS moves the caret behind the old text about 2 ms after the focus, so
// that 1 filled with 5 gives 15. Here that comes right after the script that
// focuses the field, always before the first key.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_refill_whose_old_text_the_page_kept_is_typed_once_more() {
    let (server, log) = logging(
        "<input id=n value=1><input id=w value=Oslo><textarea id=t>old</textarea><input id=stuck value=1>\
         <button onclick=\"send([n,w,t].map(e=>e.value).join())\">Save</button>\
         <script>const behind=e=>e.setSelectionRange(e.value.length,e.value.length);let typed=0;\
         for(const e of [n,w,t])e.onfocus=()=>queueMicrotask(()=>behind(e));\
         stuck.onkeydown=()=>behind(stuck);stuck.oninput=()=>typed++</script>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    for (field, value) in [("#n", "5"), ("#w", "Bergen"), ("#t", "new")] {
        let receipt = page.locator(field).fill(value).await.unwrap();
        assert_eq!(receipt.verification, Some(eoka::Evidence::Value));
        assert_eq!(receipt.effect, None, "{field}");
    }
    page.locator("button").click().await.unwrap();
    assert_eq!(received(&log, "5,Bergen,new").await, ["5,Bergen,new"]);
    browser.close().await.unwrap();

    // A field that never lets its text be replaced is typed into twice at
    // most, and fails.
    let browser = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let page = browser.new_page(&server.url).await.unwrap();
    let error = page.locator("#stuck").fill("5").await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::ValueMismatch, "{error}");
    assert_eq!(page.eval::<u32>("typed").await.unwrap(), 2);
    browser.close().await.unwrap();
}

// A page that draws its form anew for the change before, a moment later, takes
// the field away and puts one with the old value there, or puts that value back.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_field_drawn_anew_for_the_change_before_is_filled_once() {
    let (server, log) = logging(
        "<select id=country><option>a<option>b</select><input id=town><div id=form></div>\
         <button onclick=\"send(document.querySelector('#zip').value)\">Save</button>\
         <script>let after=0,back=false,busy=0;const draw=()=>{form.innerHTML='<input id=zip>';\
         form.firstChild.value='old'};draw();const later=()=>{setTimeout(()=>{\
         const end=performance.now()+busy;while(performance.now()<end);});setTimeout(\
         ()=>back?form.firstChild.value='old':draw(),after)};\
         country.onchange=later;town.onchange=later</script>",
    )
    .await;
    for mode in [eoka::Mode::Plain, eoka::Mode::default()] {
        let browser = support::launch(|c| c.mode = mode).await;
        // The last page is busy meanwhile, so its timer goes off late.
        for (after, back, busy) in [
            (0, false, 0),
            (10, false, 0),
            (0, true, 0),
            (10, true, 0),
            (10, false, 80),
        ] {
            for change in ["#country", "#town"] {
                let page = browser.new_page(&server.url).await.unwrap();
                page.eval(&format!("draw(),after={after},back={back},busy={busy}"))
                    .discard()
                    .await
                    .unwrap();
                if change == "#country" {
                    page.locator(change).select(["b"]).await.unwrap();
                } else {
                    page.locator(change).fill("Bern").await.unwrap();
                }
                let filled = page.locator("#zip").fill("12345").await;
                let receipt = filled
                    .unwrap_or_else(|error| panic!("{change} {after} {back} {busy}: {error}"));
                assert_eq!(receipt.verification, Some(eoka::Evidence::Value));
                page.locator("button").click().await.unwrap();
                assert_eq!(
                    received(&log, "12345").await,
                    ["12345"],
                    "{change} {after} {busy}"
                );
            }
        }
        browser.close().await.unwrap();
    }
}

// A field that acts on the text and then empties, goes away, gives up the focus
// or shows its old value looks like one that the page drew anew. It must not
// get the text again.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_field_that_acts_on_the_text_acts_once() {
    // What the page does once the field holds four characters, and the old value.
    const ACTS: [(&str, &str); 8] = [
        ("field.blur()", ""),
        ("field.value = '', field.blur()", ""),
        ("field.remove()", ""),
        ("field.disabled = true", ""),
        ("draw()", ""),
        ("draw(), form.firstChild.focus()", ""),
        ("setTimeout(draw, 0)", ""),
        ("field.value = 'old'", "old"),
    ];
    let (server, log) = logging(
        "<select id=before><option>a<option>b</select><div id=form></div><script>\
         let act,old='';const draw=()=>{form.innerHTML='<input id=code>';\
         const field=form.firstChild;field.value=old;field.oninput=()=>{\
         if(field.value==='1234'){send(field.value);act(field)}}}</script>",
    )
    .await;
    let browser = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    for (act, old) in ACTS {
        // With the last character, and with more to type.
        for text in ["1234", "123456"] {
            let page = browser.new_page(&server.url).await.unwrap();
            page.eval(&format!("old='{old}',act=field=>{{{act}}},draw()"))
                .discard()
                .await
                .unwrap();
            page.locator("#before").select(["b"]).await.unwrap();
            // Some of these fills fail: the field does not hold the text.
            let filled = page
                .locator("#code")
                .fill(text)
                .timeout(Duration::from_secs(5));
            let filled = filled.await.map(|receipt| receipt.dispatch);
            page.eval("send('end')").discard().await.unwrap();
            let sent = received(&log, "end").await;
            assert_eq!(sent, ["1234", "end"], "{act} {text}: {filled:?}");
        }
    }
    browser.close().await.unwrap();
}

// A combo box completes the text and selects what it added. Only for words
// that is what was asked for: a longer number or code is another value.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn words_that_the_page_completes_count_and_numbers_do_not() {
    let (server, log) = logging(
        "<input id=i><button onclick=send(i.value)>Save</button><script>\
         const list=['Norway','Saint Lucia','100','USD','Order 7','ann@b.test','Male','Peru'];\
         i.oninput=e=>{const typed=i.value,at=typed.length;if(!at||e.inputType.startsWith('delete'))return;\
         const full=list.find(o=>o.toLowerCase().startsWith(typed.toLowerCase()));\
         if(full&&full.length>at){i.value=full;i.setSelectionRange(full==='Peru'?full.length:at,full.length)}}</script>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let field = page.locator("#i");
    for (typed, completed) in [("Nor", "Norway"), ("saint l", "Saint Lucia")] {
        let receipt = field.fill(typed).await.unwrap();
        assert_eq!(receipt.verification, Some(eoka::Evidence::Value));
        assert_eq!(receipt.effect, Some(eoka::ClickEffect::ValueChange));
        page.locator("button").click().await.unwrap();
        assert_eq!(received(&log, completed).await, [completed]);
    }
    let exact = field.fill("Norway").await.unwrap();
    assert_eq!(exact.effect, None);
    for typed in ["10", "US", "Order", "ann", "M", "P"] {
        let error = field.fill(typed).await.unwrap_err();
        let mismatch = eoka::ErrorCode::ValueMismatch;
        assert_eq!(error.code(), mismatch, "{typed}: {error}");
    }
    browser.close().await.unwrap();
}

// Leaving a field draws the whole form anew, as with a partial postback, so the
// press on the next field takes that one away before anything is typed.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn fields_of_a_form_that_is_drawn_anew_after_each_are_filled_once() {
    let (server, log) = logging(
        "<div id=box></div><button onclick=\"send('saved '+JSON.stringify(held))\">Save</button><script>\
         const held={a:'',b:'old',c:'old'};let always=false;const draw=()=>{box.innerHTML='';\
         for(const id in held){const e=document.createElement('input');e.id=id;e.value=held[id];\
         e.onchange=()=>{held[id]=e.value;send(id+'='+e.value);draw()};\
         e.onmousedown=()=>{if(always){send('pressed');draw()}};box.append(e)}};draw()</script>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    for (field, value) in [("#a", "Ada"), ("#b", "Bonn"), ("#c", "")] {
        page.locator(field).fill(value).await.unwrap();
    }
    page.locator("button").click().await.unwrap();
    let saved = r#"saved {"a":"Ada","b":"Bonn","c":""}"#;
    assert_eq!(
        received(&log, saved).await,
        ["a=Ada", "b=Bonn", "c=", saved]
    );

    // A page that does so at every press gets two presses, and no text.
    page.eval("always=true").discard().await.unwrap();
    let error = page.locator("#b").fill("Rome").await.unwrap_err();
    let changed = eoka::ErrorCode::ActionabilityChanged;
    assert_eq!(error.code(), changed, "{error}");
    page.eval("send('end')").discard().await.unwrap();
    assert_eq!(received(&log, "end").await, ["pressed", "pressed", "end"]);
    browser.close().await.unwrap();
}

/// Drop-downs that go back to `b`, their first option, for each choice. `make`
/// adds one; what the page is given goes to the server.
const MENUS: &str = "<style>#far{margin-top:4000px}.box{position:relative;display:inline-block}\
     .over{position:absolute;inset:0;background:#eee}</style><p id=out></p><script>\
     const make=(id,title,{on='change',more='',count=3,attrs='',late=null,over=''}={})=>{\
     let options=`<option ${more}>${title}</option>`;\
     for(let i=1;i<count;i++)options+=`<option value=v${i}>Item ${i}</option>`;\
     document.write(`<div id=${id} class=box><select ${attrs}>${options}</select>${over}</div>`);\
     const list=document.querySelector(`#${id} select`);\
     list.addEventListener(on,()=>{const value=list.value;if(value===list.options[0].value)return;\
     send(id+' '+value);out.textContent=id;list.selectedIndex=0;\
     if(late)setTimeout(()=>{list.value=value},late)})};\
     make('plain','Actions',{more:'value=0'});\
     make('input','Choose',{on:'input'});\
     make('long','Go to...',{count:60});\
     make('disabled','X',{more:'disabled selected'});\
     make('covered','-- none --',{over:'<div class=over></div>'});\
     make('far','Select one');\
     make('amount','1');\
     make('later','1',{late:300});\
     </script>";

// The page acts on the choice as it gets it, so a second one would act twice.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_menu_that_goes_back_to_its_title_gets_a_choice_once() {
    let (server, log) = logging(MENUS).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    for (id, value) in [
        ("plain", "v2"),
        ("input", "v2"),
        ("long", "v45"),
        ("disabled", "v1"),
        ("covered", "v2"),
        ("far", "v1"),
    ] {
        let menu = page.locator(format!("#{id} select").as_str());
        let sent = format!("{id} {value}");
        for _ in 0..2 {
            let receipt = menu.select([value]).await;
            let receipt = receipt.unwrap_or_else(|error| panic!("{id}: {error}"));
            assert_eq!(receipt.outcome, eoka::ActionOutcome::OutcomeUnknown, "{id}");
            assert_eq!(receipt.verification, None, "{id}");
            assert_eq!(receipt.dispatch, DispatchState::Acknowledged, "{id}");
            page.eval("send('end')").discard().await.unwrap();
            assert_eq!(received(&log, "end").await, [sent.as_str(), "end"]);
        }
    }
    browser.close().await.unwrap();
}

// A quantity that goes back to 1 looks like a refusal, so it is no success, but
// it is not asked for again either. An expectation decides instead, and so does
// the page that shows the choice after all.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_choice_that_the_page_turns_down_is_made_once_and_no_success() {
    let (server, log) = logging(MENUS).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let amount = page.locator("#amount select");
    let refused = amount.select(["v2"]).timeout(Duration::from_secs(8)).await;
    let error = refused.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::ActionTimeout, "{error}");
    assert!(error.to_string().contains("got the choice once"), "{error}");
    page.eval("send('end')").discard().await.unwrap();
    assert_eq!(received(&log, "end").await, ["amount v2", "end"]);

    page.eval("out.textContent=''").discard().await.unwrap();
    let shown = eoka::Expectation::text("#out", "amount");
    let receipt = amount.select(["v1"]).expect(shown).await.unwrap();
    assert_eq!(receipt.verification, Some(eoka::Evidence::Text));
    assert_eq!(received(&log, "amount v1").await, ["amount v1"]);

    let later = page.locator("#later select").select(["v1"]).await.unwrap();
    assert_eq!(later.verification, Some(eoka::Evidence::Selected));
    assert_eq!(received(&log, "later v1").await, ["later v1"]);
    browser.close().await.unwrap();
}

// Such a menu may submit its form too: the page is gone with the list back at
// its title, but it had the choice before.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_menu_that_submits_its_form_and_goes_back_gets_a_choice_once() {
    let log = Log::default();
    let sent = log.clone();
    let server = HttpFixture::start(move |request| {
        let sent = sent.clone();
        async move {
            let choice = String::from_utf8_lossy(&request.body).into_owned();
            if !choice.is_empty() {
                sent.lock().unwrap().push(choice.clone());
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Response::html(&format!(
                "<form method=post><select name=do onchange=\"form.submit();selectedIndex=0\">\
                 <option value=''>Actions<option value=pay>Pay</select></form><p id=out>{choice}</p>"
            ))
        }
    })
    .await;
    // The form may go before, during or after the read of the choice: several
    // tries, at both paces.
    for mode in [eoka::Mode::Plain, eoka::Mode::default()] {
        let browser = support::launch(|c| c.mode = mode).await;
        let page = browser.new_blank_page().await.unwrap();
        for _ in 0..8 {
            page.goto(&server.url).await.unwrap();
            let receipt = page.locator("select").select(["pay"]).await.unwrap();
            assert_eq!(receipt.outcome, eoka::ActionOutcome::OutcomeUnknown);
            page.wait_until(eoka::Expectation::text("#out", "do=pay"))
                .await
                .unwrap();
            assert_eq!(received(&log, "do=pay").await, ["do=pay"]);
        }
        browser.close().await.unwrap();
    }
}

// Menus whose title says nothing in English, and pages that take the choice
// above the list, before the list's own listeners.
const FOREIGN_MENUS: &str = "<style>.box{margin:12px;width:200px}</style><p id=out></p><script>\
     const make=(id,options)=>document.write(`<div id=${id} class=box><select>${options}</select></div>`);\
     const verbs='<option value=del>Löschen<option value=mail>Senden';\
     make('german','<option value=0>Aktionen'+verbs);\
     make('counted','<option value=0>Aktionen (3)'+verbs);\
     make('later','<option value=0>操作'+verbs);\
     make('above','<option value=0>Aktionen'+verbs);\
     make('silent','<option value=0>Aktionen'+verbs);\
     make('told','<option value=s>Klein<option value=del>Groß');\
     const take=(event,id)=>{const list=event.target;if(list.parentNode.id!==id||list.selectedIndex===0)return;\
     send(id+' '+list.value);list.selectedIndex=0;return list};\
     for(const id of ['german','counted','told'])\
     document.querySelector(`#${id} select`).addEventListener('change',event=>{\
     if(take(event,id)&&id==='told')event.target.setAttribute('aria-invalid','true')});\
     document.querySelector('#later select').addEventListener('change',event=>setTimeout(()=>take(event,'later')));\
     document.addEventListener('input',event=>take(event,'above'),true);\
     document.addEventListener('input',event=>{if(take(event,'silent'))event.stopImmediatePropagation()},true);\
     </script>";

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_menu_in_another_language_or_taken_from_above_gets_a_choice_once() {
    let (server, log) = logging(FOREIGN_MENUS).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    for id in ["german", "counted", "later", "above", "silent"] {
        let css = format!("#{id} select");
        let menu = page.locator(css.as_str());
        let sent = format!("{id} del");
        for _ in 0..2 {
            let receipt = menu.select(["del"]).await;
            let receipt = receipt.unwrap_or_else(|error| panic!("{id}: {error}"));
            if id != "later" {
                assert_eq!(receipt.outcome, eoka::ActionOutcome::OutcomeUnknown, "{id}");
                assert_eq!(receipt.verification, None, "{id}");
            }
            assert_eq!(received(&log, &sent).await, [sent.as_str()]);
            page.wait_until(eoka::Expectation::value(css.as_str(), "0"))
                .await
                .unwrap();
        }
    }
    page.eval("send('end')").discard().await.unwrap();
    assert_eq!(received(&log, "end").await, ["end"]);

    // The page marks the list: that is a refusal, wherever it goes back to.
    let told = page.locator("#told select").select(["del"]);
    let error = told.timeout(Duration::from_secs(8)).await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::ActionTimeout, "{error}");
    page.eval("send('end')").discard().await.unwrap();
    assert_eq!(received(&log, "end").await, ["told del", "end"]);
    browser.close().await.unwrap();
}

// The page draws the list anew for the choice. If the new one holds the old
// option, or none, the page may have turned the choice down.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_redrawn_drop_down_with_another_option_is_no_proof() {
    let (server, log) = logging(
        "<div id=box></div><script>let size='m';const draw=()=>{\
         box.innerHTML='<select><option value=s>Klein<option value=m>Mittel<option value=l>Groß</select>';\
         const list=box.firstChild;list.value=size;list.onchange=()=>{send(list.value);\
         if(list.value!=='l')size=list.value;draw()}};draw()</script>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let list = page.locator("select");
    let taken = list.select(["s"]).await.unwrap();
    assert_eq!(taken.verification, Some(eoka::Evidence::Selected));
    let refused = list.select(["l"]).await.unwrap();
    assert_eq!(refused.outcome, eoka::ActionOutcome::OutcomeUnknown);
    assert_eq!(refused.verification, None);
    list.select(["m"]).await.unwrap();
    assert_eq!(received(&log, "m").await, ["s", "l", "m"]);
    browser.close().await.unwrap();
}

// Each formatter reads its field as a number, shows that number in the notation
// of a country and sends it: what the page took must be the amount filled.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_amount_shown_in_another_notation_counts_only_if_the_page_took_it() {
    let (server, log) = logging(
        "<meta charset=utf-8><input id=f><script>let point, show;\
         f.onchange=()=>{let v=f.value.replace(/[٠-٩]/g,d=>d.charCodeAt(0)-1632).normalize('NFKC');\
         v=v.replace(point===','?/[^\\d,-]/g:/[^\\d.-]/g,'').replace(',','.');f.value=show(+v);send(''+ +v)}</script>",
    )
    .await;
    let format = |language: &str, options: &str| {
        format!("new Intl.NumberFormat('{language}',{{{options}}}).format")
    };
    let euro = format("de-DE", "style:'currency',currency:'EUR'");
    let french = format("fr-FR", "style:'currency',currency:'EUR'");
    let real = format("pt-BR", "style:'currency',currency:'BRL'");
    let krone = format("nb-NO", "style:'currency',currency:'NOK'");
    let swiss = format("de-CH", "minimumFractionDigits:2");
    let german = format("de-DE", "");
    let english = format("en-US", "");
    // What the page reads as its decimal mark, how it shows a number, what is
    // filled, the number it takes, and whether that is the same amount.
    let cases = [
        (",", &euro, "1234,56", "1234.56", true),
        (",", &euro, "-1234,5", "-1234.5", true),
        (",", &euro, "1500", "1500", true),
        (",", &french, "1234,56", "1234.56", true),
        (",", &real, "1234,56", "1234.56", true),
        (",", &krone, "-1234,56", "-1234.56", true),
        (".", &swiss, "1234.5", "1234.5", true),
        (",", &german, "1234,56", "1234.56", true),
        (",", &german, "0,5", "0.5", true),
        (",", &german, "١٢٣٤,٥", "1234.5", true),
        (",", &german, "１２３４,５", "1234.5", true),
        // Right, but "1.500" could be 1.5.
        (",", &german, "1500", "1500", false),
        // The page read another number.
        (",", &euro, "1234.56", "123456", false),
        (",", &german, "1.5", "15", false),
        (".", &english, "1234,56", "123456", false),
        (".", &english, "12345,67", "1234567", false),
        (".", &german, "1.500", "1.5", false),
        (",", &english, "1,500", "1.5", false),
    ];
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    for (point, show, value, taken, same) in cases {
        page.eval(&format!(
            "{{point='{point}';show={show};f.value='';f.blur()}}"
        ))
        .discard()
        .await
        .unwrap();
        // The page formats once the field is left.
        page.eval("f.oninput=()=>f.dispatchEvent(new Event('change'))")
            .discard()
            .await
            .unwrap();
        let filled = page
            .act(eoka::Action::Fill {
                target: "css:#f".into(),
                value: value.into(),
                input_mode: Some(eoka::InputMode::Bulk),
            })
            .await;
        let shown: String = page.eval("f.value").await.unwrap();
        match filled {
            Ok(receipt) => {
                assert!(same, "{value} is not {shown}");
                assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);
                let changed = (shown != value).then_some(eoka::ClickEffect::ValueChange);
                assert_eq!(receipt.effect, changed, "{value} as {shown}");
            }
            Err(error) => {
                assert!(!same, "{value} is {shown}: {error}");
                assert_eq!(error.code(), "value_mismatch");
            }
        }
        assert_eq!(
            received(&log, taken).await.last().unwrap(),
            taken,
            "{shown}"
        );
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn select_finds_a_label_by_how_it_looks() {
    let (server, log) = logging(
        "<meta charset=utf-8><select id=s onchange='send(value)'><option value=0>--\
         <option value=1>Rechts&shy;schutz<option value=2>東京　都<option value=3>O&#x308;sterreich\
         <option value=4>&rlm;ישראל<option value=5>a&shy;b<option value=6>a&#8203;b<option value=7>ab</select>",
    )
    .await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let list = page.locator("#s");
    for (label, value) in [
        ("Rechtsschutz", "1"),
        ("東京 都", "2"),
        ("Österreich", "3"),
        ("ישראל", "4"),
        // Exactly this one, though others look the same.
        ("ab", "7"),
    ] {
        list.select_by_label([label]).await.unwrap();
        assert_eq!(received(&log, value).await, [value], "{label}");
    }
    for label in ["a\u{2060}b", "Osterreich", "東京都"] {
        let call = list.select_by_label([label]);
        let refused = call.options(ActionOptions::default().fail_fast()).await;
        assert!(refused.is_err(), "{label:?}");
    }
    assert_eq!(page.eval::<String>("s.value").await.unwrap(), "7");
    browser.close().await.unwrap();
}

// Runs once more in a process without a locale, as in a bare container.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_file_name_in_any_script_survives_without_a_locale() {
    const BARE: &str = "EOKA_TEST_WITHOUT_LOCALE";
    if std::env::var_os(BARE).is_none() {
        let mut bare = std::process::Command::new(std::env::current_exe().unwrap());
        bare.args(["--ignored", "--exact", "--nocapture"])
            .arg("forms::a_file_name_in_any_script_survives_without_a_locale")
            .env(BARE, "1");
        for name in ["LC_ALL", "LC_CTYPE", "LANG"] {
            bare.env_remove(name);
        }
        let run = tokio::task::spawn_blocking(move || bare.output());
        let run = run.await.unwrap().unwrap();
        // A name that matches no test also exits 0.
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert!(stdout.contains("1 passed"), "{run:?}");
        return;
    }
    let (server, log) = logging(
        "<meta charset=utf-8><input type=file id=f onchange='const r=new FileReader();\
         r.onload=()=>send(files[0].name+\": \"+r.result);r.readAsText(files[0])'>\
         <a href='data:application/octet-stream,x' download='報告書 größe.txt'>x</a>",
    )
    .await;
    let directory = support::Directory::new();
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    for name in ["報告書 最終.txt", "größe.txt", "отчёт.txt", "👍🏽.txt"] {
        let path = directory.0.join(name);
        std::fs::write(&path, "Inhalt ü").unwrap();
        page.locator("#f").upload([&path]).await.unwrap();
        let sent = format!("{name}: Inhalt ü");
        assert_eq!(received(&log, &sent).await, [sent.as_str()]);
    }
    let mut watch = browser.watch_downloads(&directory.0).await.unwrap();
    page.locator("a").click().await.unwrap();
    let begun = watch.next_event_timeout(Duration::from_secs(20)).await;
    let Some(eoka::DownloadEvent::Beginning(download)) = begun.unwrap() else {
        panic!("no download began");
    };
    assert_eq!(download.suggested_filename, "報告書 größe.txt");
    watch.stop().await.unwrap();
    browser.close().await.unwrap();
}

const DIAL: &str = "<option value=''>Code</option><option value='+44'>United Kingdom</option><option value='+44'>Jersey</option><option value='+1' disabled>Unlisted</option><option value='+1'>United States</option><option value='+1'>Canada</option>";

// A label names one option, whatever others have the same value.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn select_picks_the_labelled_option_among_some_with_one_value() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    let far = (0..60).map(|i| format!("<option value='+{}'>Land {i}</option>", i / 2));
    let far = far.collect::<Vec<_>>().concat();
    let show = |kind: &str, options: &str| {
        let html = format!("<select id=s {kind}>{options}</select>");
        let html = serde_json::to_string(&html).unwrap();
        let script =
            format!("document.body.innerHTML={html};window.changes=0;s.onchange=()=>changes++;0");
        let page = page.clone();
        async move { page.eval(&script).discard().await.unwrap() }
    };
    let held = || async {
        page.eval::<Vec<String>>("[...s.selectedOptions].map(o=>o.label).concat(String(changes))")
            .await
            .unwrap()
    };
    for (kind, options, labels, times) in [
        ("", DIAL, vec!["Canada"], "1"),
        ("", DIAL, vec!["United States"], "1"),
        ("", DIAL, vec!["Jersey"], "1"),
        ("", &far, vec!["Land 41"], "1"),
        ("size=4", DIAL, vec!["Canada"], "1"),
        ("multiple", DIAL, vec!["Jersey", "United States"], "1"),
    ] {
        show(kind, options).await;
        let receipt = page.locator("#s").select_by_label(labels.clone()).await;
        assert_eq!(receipt.unwrap().verification, Some(Evidence::Selected));
        let want = [labels, vec![times]].concat();
        assert_eq!(held().await, want, "{kind}");
    }
    show("", DIAL).await;
    // From one to the other, and back by the value they share.
    for (label, times) in [("United States", "1"), ("Canada", "2")] {
        page.locator("#s").select_by_label([label]).await.unwrap();
        assert_eq!(held().await, [label, times]);
    }
    let receipt = page.locator("#s").select(["+1"]).await.unwrap();
    assert_eq!(receipt.verification, Some(Evidence::AlreadySatisfied));
    page.locator("#s").select(["+44"]).await.unwrap();
    assert_eq!(held().await, ["United Kingdom", "3"]);
    // The page puts it back in place, and draws it anew.
    for handler in [
        "s.onchange=()=>{const at=s.selectedIndex;s.selectedIndex=0;setTimeout(()=>{s.selectedIndex=at;changes++;s.after('handled')},20)}",
        "s.onchange=()=>{const at=s.selectedIndex;setTimeout(()=>{const n=s.cloneNode(true);s.replaceWith(n);n.selectedIndex=at;changes++;n.after('handled')})}",
    ] {
        show("", DIAL).await;
        page.eval(handler).discard().await.unwrap();
        page.locator("#s").select_by_label(["Canada"]).await.unwrap();
        page.wait_until(Expectation::text_contains("body", "handled")).await.unwrap();
        assert_eq!(held().await, ["Canada", "1"], "{handler}");
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn select_finds_an_option_by_its_label_attribute() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<select id=s><option value=a label=Alpha>one<option value=b label=Beta>two</select>'")
        .discard()
        .await
        .unwrap();
    for (label, value) in [("Beta", "b"), ("Alpha", "a"), ("two", "b")] {
        page.locator("#s").select_by_label([label]).await.unwrap();
        let held: String = page.eval("s.value").await.unwrap();
        assert_eq!(held, value, "{label}");
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn select_waits_for_options_that_load_on_focus() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<select id=s><option>Choose</select>';window.loads=0;s.onfocus=()=>{loads++;setTimeout(()=>s.add(new Option('Beta','b')),100)};0")
        .discard()
        .await
        .unwrap();
    page.locator("#s").select_by_label(["Beta"]).await.unwrap();
    let held: (String, u32) = page.eval("[s.value,loads]").await.unwrap();
    assert_eq!(held, ("b".into(), 1));
    browser.close().await.unwrap();
}

// The next key is meant for the field, though there was nothing to fill.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_field_that_holds_the_text_already_gets_the_focus() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    for human in [false, true] {
        for (field, value) in [
            ("<input id=t value=query>", "query"),
            ("<input id=t type=date value=2024-02-29>", "2024-02-29"),
        ] {
            let html = format!("<form><input id=o autofocus>{field}<button>Go</button></form>");
            let script = format!("document.body.innerHTML={html:?};window.sent=[];window.edits=0;document.forms[0].onsubmit=e=>{{e.preventDefault();sent.push(document.activeElement.id)}};t.oninput=()=>edits++;o.focus();0");
            page.eval(&script).discard().await.unwrap();
            let fill = page.locator("#t").fill(value);
            let receipt = if human { fill.human() } else { fill }.await.unwrap();
            assert_eq!(receipt.verification, Some(Evidence::AlreadySatisfied));
            page.act(Action::press_key("Enter")).await.unwrap();
            let sent: (Vec<String>, u32) = page.eval("[sent,edits]").await.unwrap();
            assert_eq!(sent, (vec!["t".to_owned()], 0), "{field}");
        }
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_field_that_is_read_only_until_it_has_the_focus_is_filled() {
    const FIELD: &str =
        "<input id=t value=old readonly onfocus=\"this.removeAttribute('readonly')\">";
    let browser = support::site_isolated_browser().await;
    let inner = HttpFixture::html(FIELD).await;
    let other = format!("http://other.test:{}/", inner.port());
    let page = browser.new_page(&inner.url).await.unwrap();
    let framed = format!("document.body.innerHTML='<iframe src=\"{other}\"></iframe>'");
    for in_frame in [false, true] {
        for human in [false, true] {
            for (append, want) in [(false, "new"), (true, "oldnew")] {
                page.goto(&inner.url).await.unwrap();
                if in_frame {
                    page.eval(&framed).discard().await.unwrap();
                }
                let field = page.locator("#t");
                let call = if append {
                    field.type_text("new")
                } else {
                    field.fill("new")
                };
                let call = if human { call.human() } else { call };
                call.timeout(Duration::from_secs(10)).await.unwrap();
                let held = field.element().await.unwrap().value().await.unwrap();
                assert_eq!(held, want, "framed {in_frame}, human {human}");
            }
        }
    }
    // One that stays read-only is not typed into, and says why.
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<input id=t value=old readonly>'")
        .discard()
        .await
        .unwrap();
    let locked = page.locator("#t").fill("new").human();
    let error = locked.timeout(Duration::from_secs(3)).await.unwrap_err();
    assert_eq!(error.code(), ErrorCode::ActionTimeout);
    assert!(error.to_string().contains("readonly"), "{error}");
    browser.close().await.unwrap();
}

// A node without a style has no paddings to reckon with.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_number_field_replaced_on_focus_is_filled() {
    let browser = support::browser().await;
    let page = browser.new_blank_page().await.unwrap();
    page.eval("document.body.innerHTML='<input id=t type=number value=12>';t.addEventListener('focus',()=>setTimeout(()=>{const n=t.cloneNode();t.replaceWith(n);n.focus()},30),{once:true});0")
        .discard()
        .await
        .unwrap();
    page.locator("#t").fill("5").human().await.unwrap();
    let held: String = page
        .eval("document.querySelector('#t').value")
        .await
        .unwrap();
    assert_eq!(held, "5");
    browser.close().await.unwrap();
}
