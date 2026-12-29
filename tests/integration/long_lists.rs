//! Picking an option far down a native drop-down.
use crate::support;
use std::sync::{
    atomic::{AtomicUsize, Ordering::SeqCst},
    Arc,
};
use std::time::Duration;

/// macOS draws the popup as a native menu that dispatched keys never reach,
/// so there the value is assigned by script.
const TRUSTED: bool = !cfg!(target_os = "macos");

/// Counts an action's input commands, and holds one back for longer than
/// Chrome remembers typed letters.
#[derive(Default)]
struct Observer {
    sent: AtomicUsize,
    hold: Option<usize>,
}

impl eoka::DispatchObserver for Observer {
    fn before_dispatch(&self, phase: eoka::DispatchPhase) -> eoka::ObserverFuture<'_> {
        let input = phase == eoka::DispatchPhase::Input;
        let held = input && Some(self.sent.fetch_add(1, SeqCst)) == self.hold;
        Box::pin(async move {
            if held {
                tokio::time::sleep(Duration::from_millis(1500)).await;
            }
            Ok(())
        })
    }
}

/// Fill `#s` with `options` and record what it reports.
const FILL: &str = "for(const option of options)s.append(option);\
    window.events=[];\
    for(const type of ['input','change'])\
    s.addEventListener(type,event=>events.push([type,event.isTrusted,s.value]));";

fn numbered(count: usize) -> String {
    format!(
        "const options=Array.from({{length:{count}}},(_,i)=>new Option('Option '+i,'v'+i));{FILL}"
    )
}

/// Pick `value`, check that the page heard of nothing else, and return how
/// many input commands it took.
async fn pick(page: &eoka::Page, value: &str, hold: Option<usize>) -> usize {
    let observer = Arc::new(Observer {
        hold,
        ..Observer::default()
    });
    let mut options = eoka::ActionOptions::default();
    options.observer = Some(observer.clone());
    page.locator("#s")
        .select([value])
        .options(options)
        .await
        .unwrap();
    let events: serde_json::Value = page.eval("events.splice(0)").await.unwrap();
    assert_eq!(
        events,
        serde_json::json!([["input", TRUSTED, value], ["change", TRUSTED, value]])
    );
    observer.sent.load(SeqCst)
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_far_option_takes_few_keys() {
    let browser = support::browser().await;
    let page = browser
        .new_page("data:text/html,<select id=s></select>")
        .await
        .unwrap();
    page.eval(&numbered(1000)).discard().await.unwrap();
    // Back up to a label that starts many others, to a neighbour, to the ends.
    for value in ["v900", "v13", "v14", "v999", "v0", "v500"] {
        let sent = pick(&page, value, None).await;
        assert!(sent <= 40, "{sent} input commands to pick {value}");
    }
    // A stall between two letters makes Chrome start a new search.
    pick(&page, "v77", Some(8)).await;
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn awkward_labels_are_picked_exactly() {
    let browser = support::browser().await;
    let page = browser
        .new_page(
            "data:text/html;charset=utf-8,<select id=s>\
             <option value=first>Choose\
             <option value=space>&nbsp;&nbsp;Indented\
             <option value=twin1>Twin<option value=gone hidden>Twin<option value=twin2>Twin\
             <option value=off disabled>Aab<option value=aa>Aa<option value=aab>aab\
             <optgroup label=Closed disabled><option value=closed>Zürich</optgroup>\
             <optgroup label=Unseen hidden><option value=unseen>Zürich</optgroup>\
             <optgroup label=Open><option value=zurich>Zürich<option value=zug>Zug</optgroup>\
             <option value=tokyo>東京<option value=kyoto>京都<option value=kyotofu>京都府\
             <option value=street>Straße<option value=smile>😀 Smile\
             <option value=label label='Shown &amp;lt; <b>'>Hidden text\
             <option value=lower>case<option value=upper>CASE\
             <option value=twin3>Twin<option value=blank> <option value=last>Zz</select>",
        )
        .await
        .unwrap();
    page.eval(&format!("const options=[];{FILL}"))
        .discard()
        .await
        .unwrap();
    let values = [
        "space", "twin1", "twin2", "aa", "aab", "zurich", "zug", "tokyo", "kyoto", "kyotofu",
        "street", "smile", "label", "lower", "upper", "twin3", "blank",
    ];
    for value in values {
        pick(&page, value, None).await;
        pick(&page, "last", None).await;
        pick(&page, value, None).await;
        pick(&page, "first", None).await;
    }
    browser.close().await.unwrap();
}

// Some lists load or sort their options once opened, so the planned keys lead
// elsewhere, and one may even drop the option asked for.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_list_that_changes_as_it_opens_never_gets_a_wrong_option() {
    let browser = support::browser().await;
    let page = browser
        .new_page("data:text/html,<select id=s></select>")
        .await
        .unwrap();
    page.eval(&format!(
        "{}s.addEventListener('mousedown',()=>{{\
         const value=s.value;s.append(...[...s.options].reverse());s.value=value}})",
        numbered(60)
    ))
    .discard()
    .await
    .unwrap();
    for value in ["v45", "v13", "v31", "v59", "v7"] {
        pick(&page, value, None).await;
    }
    page.eval("s.addEventListener('mousedown',()=>s.querySelector('[value=v40]').remove())")
        .discard()
        .await
        .unwrap();
    let picked = page.locator("#s").select(["v40"]).await;
    let value: String = page.eval("s.value").await.unwrap();
    if TRUSTED {
        let gone = picked.unwrap_err();
        assert_eq!(gone.code(), eoka::ErrorCode::TargetUnavailable, "{gone}");
        assert_eq!(value, "v7");
        let events: usize = page.eval("events.length").await.unwrap();
        assert_eq!(events, 0);
    } else {
        // Nothing is pressed on macOS, so the option is still there.
        picked.unwrap();
        assert_eq!(value, "v40");
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_far_option_in_a_cross_site_iframe() {
    let list = format!("<select id=s></select><script>{}</script>", numbered(500));
    let fixture = support::HttpFixture::start(move |request| {
        let body = match request.target.as_str() {
            "/" => "<body><script>const f=document.createElement('iframe');\
                    f.src=`http://other.test:${location.port}/list`;\
                    document.body.append(f)</script>"
                .to_owned(),
            "/list" => list.clone(),
            _ => String::new(),
        };
        async move { support::Response::html(&body) }
    })
    .await;
    let browser = support::site_isolated_browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let select = page.locator("#s");
    for value in ["v333", "v33"] {
        select.select([value]).await.unwrap();
        let shown = select.element().await.unwrap().value().await.unwrap();
        assert_eq!(shown, value);
    }
    browser.close().await.unwrap();
}

/// A drop-down with three options, among `body`, that records its events.
fn short(body: &str) -> String {
    format!(
        "data:text/html,<body style='margin:0'>{body}<script>events=[];\
         for(const o of ['v0','v1','v2'])s.add(new Option(o,o));\
         for(const t of ['input','change'])\
         s.addEventListener(t,e=>events.push([t,e.isTrusted,s.value]))</script>"
    )
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_drop_down_out_of_view_is_scrolled_to() {
    let browser = support::browser().await;
    let bodies = [
        "<div style='height:3000px'></div><select id=s></select>",
        "<div style='height:90px;overflow:auto'><div style='height:900px'></div><select id=s></select></div>",
        // Under a header that stays.
        "<div style='position:fixed;top:0;width:100%;height:80px;background:red'></div>\
         <div style='height:3000px'><select id=s style='margin-top:1000px'></select></div>\
         <script>onload=()=>scrollTo(0,980)</script>",
    ];
    for body in bodies {
        let page = browser.new_page(&short(body)).await.unwrap();
        pick(&page, "v2", None).await;
        pick(&page, "v1", None).await;
    }
    browser.close().await.unwrap();
}

/// Where a click would not reach the drop-down, the value is assigned and
/// nothing else is clicked.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_drop_down_a_click_cannot_reach_is_assigned() {
    let events = |real: bool| serde_json::json!([["input", real, "v2"], ["change", real, "v2"]]);
    let browser = support::launch(|c| c.mode = eoka::Mode::Plain).await;
    let covered = "<div style='position:relative'><select id=s style='width:200px'></select>\
        <div style='position:absolute;inset:0;background:white' onclick='events.push(1)'>v0</div></div>";
    let moving = "<style>@keyframes m{from{top:0}to{top:900px}}</style>\
        <div style='height:3000px'></div>\
        <select id=s style='position:relative;animation:m .5s linear infinite alternate'></select>";
    for body in [covered, moving, "<select id=s></select>"] {
        let page = browser.new_page(&short(body)).await.unwrap();
        if !body.contains("style") {
            // A new tab of the window hides this one.
            browser.new_blank_page().await.unwrap();
            let state: String = page.eval("document.visibilityState").await.unwrap();
            assert_eq!(state, "hidden");
        }
        page.locator("#s").select(["v2"]).await.unwrap();
        let seen: serde_json::Value = page.eval("events").await.unwrap();
        // On a machine that draws no frame for a moment the moving one stands
        // still, and a click does reach it.
        let reached = body == moving && seen == events(true);
        assert!(reached || seen == events(false), "{seen} {body}");
    }
    browser.close().await.unwrap();
}
