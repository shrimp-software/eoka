//! Several clients of one Chrome: each popup and shared worker starts with its
//! own client's identity.
//!
//! Part of this rests on Chrome behaviour no document promises (who releases
//! a held popup, which popups wait for whom). The `chrome_*` test drives
//! Chrome directly and fails if it changes; `set_up_shared_workers` then needs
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

/// How long a popup may take to run.
const POPUP_WAIT: Duration = Duration::from_secs(30);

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
        self.popup_within(POPUP_WAIT)
            .await
            .expect("the popup must run")
    }
}

/// A Chrome other clients can connect to.
async fn host() -> eoka::Browser {
    support::launch(|c| {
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
        let click = page.locator(format!("#{kind}")).click().await.unwrap();
        let Some(popup) = site.popup_within(POPUP_WAIT).await else {
            // Whether it opened, and ran: its script sets the title `ran`.
            let tabs = browser.tabs().await;
            panic!("the {kind} popup must run; {click:?}; tabs: {tabs:?}");
        };
        assert_eq!(popup, own, "{kind} popup");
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
    async fn attach_new_targets(&self) {
        let _: Value = self
            .transport
            .send(
                "Target.setAutoAttach",
                &json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true,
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
    owner.attach_new_targets().await;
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
        owner.attach_new_targets().await;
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

/// What the design rests on: a client that holds new pages and never answers
/// keeps a page that cannot reach its opener from running, but not one that
/// can. Eoka resumes other clients' pages of the first kind at once and leaves
/// the second kind to their owner.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn chrome_waits_for_every_client_only_for_pages_without_an_opener() {
    let site = Site::start().await;
    let host = host().await;
    let endpoint = host.endpoint().unwrap().to_owned();
    let browser = client(&endpoint).await;
    let context = browser.new_context().country("DE").await.unwrap();
    let page = context.new_page(&site.fixture.url).await.unwrap();

    let silent = RawClient::connect(&endpoint).await;
    silent.attach_new_targets().await;
    for kind in LINKED {
        page.locator(format!("#{kind}")).click().await.unwrap();
        assert!(site.popup().await.starts_with("Europe/Berlin,"), "{kind}");
    }
    page.locator("#noopener").click().await.unwrap();
    assert_eq!(site.popup_within(Duration::from_secs(1)).await, None);
    drop(silent);
    assert!(site.popup().await.starts_with("Europe/Berlin,"));
    host.close().await.unwrap();
}

/// N clients that each kept a session on every page made Chrome go through
/// N * N of them for each page that closed: half a second with 200 clients.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_client_keeps_no_session_on_other_clients_pages() {
    let site = Site::start().await;
    let host = host().await;
    let endpoint = host.endpoint().unwrap().to_owned();
    let owner = RawClient::connect(&endpoint).await;
    let open = async |url: &str| {
        let page = json!({"url": url, "browserContextId": owner.context, "newWindow": true});
        let _: Value = owner
            .transport
            .send("Target.createTarget", &page)
            .await
            .unwrap();
    };
    open(&site.fixture.url).await;
    let peer = client(&endpoint).await;
    open(&site.fixture.url).await;
    let left = async {
        loop {
            let targets: Value = owner
                .transport
                .send("Target.getTargets", &json!({}))
                .await
                .unwrap();
            let pages = targets["targetInfos"].as_array().unwrap().iter();
            let pages = pages.filter(|page| page["browserContextId"] == owner.context.as_str());
            let attached: Vec<_> = pages.map(|page| page["attached"] == true).collect();
            if attached == [false, false] {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), left)
        .await
        .expect("a session is left on another client's page");
    // Its own page is still set up and usable.
    let page = peer.new_page(&site.fixture.url).await.unwrap();
    assert_eq!(page.title().await.unwrap(), "site");
    drop((owner, peer));
    host.close().await.unwrap();
}
