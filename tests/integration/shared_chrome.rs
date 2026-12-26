//! Several clients of one Chrome: none may make another wait, and each
//! popup and shared worker starts with its own client's identity.
//!
//! Part of this rests on Chrome behaviour no document promises (who releases
//! a held popup, which popups wait for whom). The tests named `chrome_*` drive
//! Chrome directly and fail if it changes; `set_up_new_targets` then needs
//! another look.

use crate::support::{self, HttpFixture, Request, Response};
use eoka::cdp::{CdpEvent, CommandFilter, Transport};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Every way a click opens a page, by element id. The first three can reach
/// their opener, the rest cannot.
const LINKED: [&str; 3] = ["window", "sized", "rel-opener"];
const UNLINKED: [&str; 3] = ["blank", "noopener", "form"];

const REPORT: &str = "const identity = () => [Intl.DateTimeFormat().resolvedOptions().timeZone, \
     navigator.hardwareConcurrency, navigator.languages].join();";

/// A site whose popups and shared worker report, with their first statement,
/// the identity they started with.
struct Site {
    fixture: HttpFixture,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Site {
    async fn start() -> Self {
        let seen = Arc::<Mutex<Vec<String>>>::default();
        let record = Arc::clone(&seen);
        let fixture = HttpFixture::start(move |request: Request| {
            let path = request.target.trim_start_matches('/').to_owned();
            let response = if let Some(reported) = path.strip_prefix("seen?") {
                record.lock().unwrap().push(reported.to_owned());
                Response::html("")
            } else if path == "worker.js" {
                let mut response = Response::html(&format!(
                    "{REPORT} const early = identity(); \
                     onconnect = (e) => e.ports[0].postMessage(early);"
                ));
                response.headers = vec![("Content-Type".into(), "text/javascript".into())];
                response
            } else if path.starts_with("popup") {
                Response::html(&format!(
                    "<script>{REPORT} fetch('/seen?' + identity()); document.title = 'ran'</script>"
                ))
            } else {
                Response::html(&format!(
                    "<title>site</title><script>{REPORT} const worker = () => new Promise((resolve) => {{ \
                       const shared = new SharedWorker('/worker.js'); \
                       shared.port.onmessage = (e) => resolve(e.data); }})</script>\
                     <button id=window onclick=\"window.open('/popup')\">w</button>\
                     <button id=sized onclick=\"window.open('/popup', 'x', 'width=400,height=300')\">s</button>\
                     <a id=rel-opener href=/popup target=_blank rel=opener>r</a>\
                     <a id=blank href=/popup target=_blank>b</a>\
                     <button id=noopener onclick=\"window.open('/popup', '', 'noopener')\">n</button>\
                     <form action=/popup target=_blank><button id=form>f</button></form>"
                ))
            };
            async move { response }
        })
        .await;
        Self { fixture, seen }
    }

    /// The next popup's report, or `None` when none runs within `timeout`.
    async fn popup_within(&self, timeout: Duration) -> Option<String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(seen) = self.seen.lock().unwrap().pop() {
                // Reported as a URL query.
                return Some(seen.replace("%2C", ","));
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn popup(&self) -> String {
        self.popup_within(Duration::from_secs(30))
            .await
            .expect("the popup must run")
    }
}

/// A Chrome other clients can connect to.
async fn host() -> eoka::Browser {
    support::browser_with(|c| {
        c.launch.extra_args.push("--remote-debugging-port=0".into());
    })
    .await
}

async fn client(endpoint: &str) -> eoka::Browser {
    eoka::Browser::connect(endpoint)
        .stealth(eoka::Stealth::default(), eoka::Viewport::default())
        .await
        .unwrap()
}

/// Click each opening element of `page` and check that its popup, and the
/// page's shared worker, start with the page's identity.
async fn check_new_targets(site: &Site, browser: &eoka::Browser, page: &eoka::Page) {
    let own: String = page.eval("identity()").await.unwrap();
    assert!(own.starts_with("Europe/Berlin,"), "{own}");
    let worker: String = page.eval("worker()").await.unwrap();
    assert_eq!(worker, own, "shared worker");
    for kind in LINKED.into_iter().chain(UNLINKED) {
        page.locator(format!("#{kind}")).click().await.unwrap();
        assert_eq!(site.popup().await, own, "{kind} popup");
        for tab in browser.tabs().await.unwrap() {
            if tab.url.ends_with("/popup") {
                browser.close_tab(&tab.id).await.unwrap();
            }
        }
    }
}

/// A client that only does what the test tells it, on its own connection, in
/// its own context.
struct RawClient {
    transport: Transport,
    context: String,
    events: tokio::sync::broadcast::Receiver<Arc<CdpEvent>>,
}

impl RawClient {
    async fn connect(endpoint: &str) -> Self {
        let transport = Transport::connect(
            endpoint,
            Duration::from_secs(30),
            CommandFilter::BlockDetectable,
        )
        .await
        .unwrap();
        let created: Value = transport
            .send(
                "Target.createBrowserContext",
                &json!({"disposeOnDetach": true}),
            )
            .await
            .unwrap();
        Self {
            context: created["browserContextId"].as_str().unwrap().to_owned(),
            events: transport.subscribe(),
            transport,
        }
    }

    /// Attach to every new page and shared worker of the browser.
    async fn attach_new_targets(&self, hold: bool) {
        let _: Value = self
            .transport
            .send(
                "Target.setAutoAttach",
                &json!({"autoAttach": true, "waitForDebuggerOnStart": hold, "flatten": true,
                    "filter": [{"type": "page"}, {"type": "shared_worker"}, {"exclude": true}]}),
            )
            .await
            .unwrap();
    }

    async fn tell(&self, session: &eoka::SessionId, method: &str, params: Value) {
        let _: Value = self
            .transport
            .send_to_session(session, method, &params)
            .await
            .unwrap();
    }

    async fn resume(&self, session: &eoka::SessionId) {
        self.tell(session, "Runtime.runIfWaitingForDebugger", json!({}))
            .await;
    }

    /// The session of the next target of this kind Chrome reports, a popup or not.
    async fn attached(&mut self, kind: &str, popup: bool) -> eoka::SessionId {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let event = self.events.recv().await.unwrap();
                let info = &event.params["targetInfo"];
                if event.method == "Target.attachedToTarget"
                    && event.session_id.is_none()
                    && info["type"] == kind
                    && info["browserContextId"] == self.context.as_str()
                    && info["openerId"].is_string() == popup
                {
                    return event.params["sessionId"].as_str().unwrap().into();
                }
            }
        })
        .await
        .expect("Chrome must report the page")
    }

    /// Open `url` and attach to it by hand.
    async fn open_unattached(&self, url: &str) -> eoka::SessionId {
        let created: Value = self
            .transport
            .send(
                "Target.createTarget",
                &json!({"url": url, "browserContextId": self.context, "newWindow": true}),
            )
            .await
            .unwrap();
        let attached: Value = self
            .transport
            .send(
                "Target.attachToTarget",
                &json!({"targetId": created["targetId"], "flatten": true}),
            )
            .await
            .unwrap();
        let page = eoka::SessionId::from(attached["sessionId"].as_str().unwrap());
        self.loaded(&page).await;
        page
    }

    /// Open `url` on the auto-attached session.
    async fn open(&mut self, url: &str) -> eoka::SessionId {
        let _: Value = self
            .transport
            .send(
                "Target.createTarget",
                &json!({"url": url, "browserContextId": self.context, "newWindow": true}),
            )
            .await
            .unwrap();
        let page = self.attached("page", false).await;
        self.resume(&page).await;
        self.loaded(&page).await;
        page
    }

    async fn loaded(&self, page: &eoka::SessionId) {
        tokio::time::timeout(Duration::from_secs(30), async {
            while self
                .eval(page, "document.title + document.readyState")
                .await
                != "sitecomplete"
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the page must load");
    }

    async fn title_other_than(&self, page: &eoka::SessionId, title: &str) -> String {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let now = self.eval(page, "document.title").await;
                if now != title {
                    return now;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the title must change")
    }

    async fn eval(&self, session: &eoka::SessionId, expression: &str) -> String {
        let reply: Value = self
            .transport
            .send_to_session(
                session,
                "Runtime.evaluate",
                &json!({"expression": expression}),
            )
            .await
            .unwrap();
        reply["result"]["value"].as_str().unwrap_or_default().into()
    }

    /// Click `id` with a user's activation once this call has returned: a
    /// held popup would hold the call too.
    async fn click(&self, page: &eoka::SessionId, id: &str) {
        self.tell(
            page,
            "Runtime.evaluate",
            json!({
                "expression": format!("setTimeout(() => document.getElementById('{id}').click(), 0)"),
                "userGesture": true,
            }),
        )
        .await;
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn popups_and_shared_workers_start_with_their_own_clients_identity() {
    let site = Site::start().await;
    let host = host().await;
    let endpoint = host.endpoint().unwrap().to_owned();
    let mut peers = Vec::new();
    for _ in 0..8 {
        peers.push(client(&endpoint).await);
    }
    let browser = client(&endpoint).await;
    let context = browser.new_context().country("DE").await.unwrap();
    let page = context.new_page(&site.fixture.url).await.unwrap();
    for _ in 0..3 {
        check_new_targets(&site, &browser, &page).await;
    }
    host.close().await.unwrap();
}

/// eoka used to resume other clients' popups at once, which released those
/// that can reach their opener before their owner had set them up.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_client_leaves_other_clients_popups_to_them() {
    let site = Site::start().await;
    let host = host().await;
    let endpoint = host.endpoint().unwrap().to_owned();
    let peer = client(&endpoint).await;
    let mut owner = RawClient::connect(&endpoint).await;
    owner.attach_new_targets(true).await;
    let page = owner.open(&site.fixture.url).await;
    for kind in LINKED.into_iter().chain(UNLINKED) {
        owner.click(&page, kind).await;
        let popup = owner.attached("page", true).await;
        assert_eq!(
            site.popup_within(Duration::from_millis(500)).await,
            None,
            "the {kind} popup ran before its owner set it up"
        );
        // A held page may answer nothing until it is resumed.
        let zone = json!({"timezoneId": "Asia/Tokyo"});
        tokio::join!(
            owner.tell(&popup, "Emulation.setTimezoneOverride", zone),
            owner.resume(&popup),
        );
        let started = site.popup().await;
        assert!(started.starts_with("Asia/Tokyo,"), "{kind}: {started}");
        owner.tell(&popup, "Page.close", json!({})).await;
    }
    let start_worker = "worker().then((w) => document.title = w); 0";
    owner.eval(&page, start_worker).await;
    let worker = owner.attached("shared_worker", false).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let identity = json!({"userAgent": "test", "acceptLanguage": "ja-JP,ja"});
    tokio::join!(
        owner.tell(&worker, "Network.setUserAgentOverride", identity),
        owner.resume(&worker),
    );
    let reported = owner.title_other_than(&page, "site").await;
    assert!(reported.ends_with(",ja-JP,ja"), "shared worker: {reported}");

    // An owner that does not attach to its popups and shared workers still
    // gets them.
    drop(owner);
    let owner = {
        let owner = RawClient::connect(&endpoint).await;
        let page = owner.open_unattached(&site.fixture.url).await;
        owner.eval(&page, start_worker).await;
        owner.title_other_than(&page, "site").await;
        owner.click(&page, "window").await;
        owner
    };
    site.popup().await;
    drop((owner, peer));
    host.close().await.unwrap();
}

/// The owner of a held popup dies: Chrome closes its context, and the other
/// clients go on.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_client_that_dies_while_its_popup_is_held_holds_nobody() {
    let site = Site::start().await;
    let host = host().await;
    let endpoint = host.endpoint().unwrap().to_owned();
    let browser = client(&endpoint).await;
    for kind in ["window", "noopener"] {
        let mut owner = RawClient::connect(&endpoint).await;
        owner.attach_new_targets(true).await;
        let page = owner.open(&site.fixture.url).await;
        owner.click(&page, kind).await;
        owner.attached("page", true).await;
        drop(owner);
        let context = browser.new_context().country("DE").await.unwrap();
        let page = context.new_page(&site.fixture.url).await.unwrap();
        check_new_targets(&site, &browser, &page).await;
        context.close().await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        while browser
            .tabs()
            .await
            .unwrap()
            .iter()
            .any(|tab| tab.url.starts_with(&site.fixture.url) || tab.url.ends_with("/popup"))
        {
            assert!(Instant::now() < deadline, "the dead client's pages stayed");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    host.close().await.unwrap();
}

/// A client whose process is suspended (its runtime runs nothing here) used
/// to keep every other client from opening a page for as long as it lasted.
#[test]
#[ignore = "requires Chrome"]
fn a_suspended_client_does_not_hold_other_clients_pages() {
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    let (running, suspended) = (runtime(), runtime());
    let (site, host) = running.block_on(async { (Site::start().await, host().await) });
    let endpoint = host.endpoint().unwrap().to_owned();
    let (paused, own, page) = suspended.block_on(async {
        let browser = client(&endpoint).await;
        let context = browser.new_context().country("DE").await.unwrap();
        let page = context.new_blank_page().await.unwrap();
        (browser, context, page)
    });
    let browser = running.block_on(client(&endpoint));

    // Suspended once it has been idle; how long that takes is up to it.
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        suspended.block_on(async { tokio::time::sleep(Duration::from_secs(4)).await });
        let opened = running.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), browser.new_page(&site.fixture.url)).await
        });
        if let Ok(page) = opened {
            page.unwrap();
            break;
        }
        assert!(
            Instant::now() < deadline,
            "a suspended client still holds new pages"
        );
    }
    // The running client's own popups are set up all the same.
    running.block_on(async {
        let context = browser.new_context().country("DE").await.unwrap();
        let page = context.new_page(&site.fixture.url).await.unwrap();
        check_new_targets(&site, &browser, &page).await;
        context.close().await.unwrap();
    });

    // Running again, it holds its popups before the click that opens them.
    // The site and host answer on their own runtime.
    std::thread::scope(|scope| {
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        scope.spawn(|| running.block_on(stopped));
        suspended.block_on(async {
            page.goto(&site.fixture.url).await.unwrap();
            check_new_targets(&site, &paused, &page).await;
            // Idle again, then straight to a click.
            tokio::time::sleep(Duration::from_secs(11)).await;
            page.locator("#noopener").click().await.unwrap();
            assert!(site.popup().await.starts_with("Europe/Berlin,"));
            own.close().await.unwrap();
        });
        stop.send(()).unwrap();
    });
    running.block_on(host.close()).unwrap();
}

/// What the design rests on: which pages wait for a client that asked Chrome
/// to hold new pages and never answers.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn chrome_holds_unlinked_pages_for_every_client_that_asks() {
    let site = Site::start().await;
    let host = host().await;
    let endpoint = host.endpoint().unwrap().to_owned();
    let browser = client(&endpoint).await;
    let context = browser.new_context().country("DE").await.unwrap();
    let page = context.new_page(&site.fixture.url).await.unwrap();

    let silent = RawClient::connect(&endpoint).await;
    silent.attach_new_targets(true).await;
    for kind in LINKED {
        page.locator(format!("#{kind}")).click().await.unwrap();
        assert!(site.popup().await.starts_with("Europe/Berlin,"), "{kind}");
    }
    let own: String = page.eval("identity()").await.unwrap();
    let worker: String = page.eval("worker()").await.unwrap();
    assert_eq!(worker, own, "shared worker");
    page.locator("#noopener").click().await.unwrap();
    assert_eq!(site.popup_within(Duration::from_secs(1)).await, None);
    // Letting go does not release what is already held, a closed connection does.
    silent.attach_new_targets(false).await;
    assert_eq!(site.popup_within(Duration::from_millis(500)).await, None);
    drop(silent);
    assert!(site.popup().await.starts_with("Europe/Berlin,"));

    let silent = RawClient::connect(&endpoint).await;
    silent.attach_new_targets(true).await;
    silent.attach_new_targets(false).await;
    let page = context.new_page(&site.fixture.url).await.unwrap();
    check_new_targets(&site, &browser, &page).await;
    host.close().await.unwrap();
}

/// An idle headless client lets go of new pages because none of its own can
/// open a popup: Chrome allows that only for a few seconds after a click.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn chrome_blocks_popups_without_a_recent_click() {
    let site = Site::start().await;
    let browser = host().await;
    let page = browser.new_page(&site.fixture.url).await.unwrap();
    let click_all = |delay: u32| {
        let ids = [LINKED, UNLINKED].concat();
        format!(
            "setTimeout(() => {{ for (const id of {ids:?}) document.getElementById(id).click(); \
             window.tried = true }}, {delay})"
        )
    };
    let tried = || async {
        while !page.eval::<bool>("window.tried === true").await.unwrap() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    page.eval(&click_all(0)).discard().await.unwrap();
    tried().await;
    assert_eq!(site.popup_within(Duration::from_secs(1)).await, None);

    page.eval("window.tried = false").discard().await.unwrap();
    page.locator("body").click().await.unwrap();
    page.eval(&click_all(6000)).discard().await.unwrap();
    tried().await;
    assert_eq!(site.popup_within(Duration::from_secs(1)).await, None);
    assert_eq!(browser.tabs().await.unwrap().len(), 1);

    // The same clicks do open popups right after a user's.
    page.locator("body").click().await.unwrap();
    page.eval(&click_all(0)).discard().await.unwrap();
    site.popup().await;
    browser.close().await.unwrap();
}
