//! How many times eoka waits for a distant browser. A relay holds Chrome's
//! answers back and counts, for each command, how many answers in a row had
//! to arrive before eoka sent it.

use crate::support::{self, HttpFixture};
use eoka::{Browser, Expectation, Page};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

/// How long each answer is held back.
const DELAY: Duration = Duration::from_millis(60);

#[derive(Default)]
struct Traffic {
    /// The round trip each unanswered command belongs to.
    asked: HashMap<u64, usize>,
    /// The latest round trip that has been answered.
    answered: usize,
    /// Every command's round trip and name, in the order sent.
    sent: Vec<(usize, String)>,
}

impl Traffic {
    fn command(&mut self, message: &Value) {
        let method = message["method"].as_str().unwrap_or_default();
        let trip = self.answered + 1;
        // Clean-up that nothing waits for.
        if method != "Runtime.releaseObjectGroup" {
            let kind = message["params"]["type"].as_str().unwrap_or(method);
            self.sent.push((trip, kind.to_owned()));
        }
        self.asked
            .insert(message["id"].as_u64().unwrap_or_default(), trip);
    }

    fn answer(&mut self, message: &Value) {
        let asked = message["id"].as_u64().and_then(|id| self.asked.remove(&id));
        self.answered = self.answered.max(asked.unwrap_or_default());
    }

    fn trips(&self) -> usize {
        self.sent.iter().map(|(trip, _)| *trip).max().unwrap_or(0)
    }

    /// The round trip that `kind` was first sent in.
    fn trip_of(&self, kind: &str) -> usize {
        let sent = self.sent.iter().find(|(_, sent)| sent == kind);
        sent.unwrap_or_else(|| panic!("no {kind} in {:?}", self.sent))
            .0
    }
}

struct Distant {
    page: Page,
    traffic: Arc<Mutex<Traffic>>,
    _browser: Browser,
    _owner: Browser,
}

impl Distant {
    async fn open(url: &str) -> Self {
        let owner = support::browser_with(|c| c.mode = eoka::Mode::Plain).await;
        let traffic = Arc::new(Mutex::new(Traffic::default()));
        let endpoint = relay(owner.endpoint().unwrap().to_owned(), traffic.clone()).await;
        let browser = Browser::connect(endpoint.as_str()).await.unwrap();
        let page = browser.new_page(url).await.unwrap();
        // Later lookups find the isolated world already made.
        assert!(page.locator("body").exists().await.unwrap());
        tokio::time::sleep(DELAY * 3).await;
        Self {
            page,
            traffic,
            _browser: browser,
            _owner: owner,
        }
    }

    /// Awaits `work` and returns what it sent, to its end.
    async fn count<T>(&self, work: impl std::future::IntoFuture<Output = T>) -> (T, Traffic) {
        *self.traffic.lock().unwrap() = Traffic::default();
        let result = work.await;
        (result, std::mem::take(&mut self.traffic.lock().unwrap()))
    }
}

/// Listens for one client and joins it to `upstream`, holding every answer
/// back for [`DELAY`]. Returns the endpoint to connect to.
async fn relay(upstream: String, traffic: Arc<Mutex<Traffic>>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut endpoint: Vec<_> = upstream.split('/').map(str::to_owned).collect();
    endpoint[2] = listener.local_addr().unwrap().to_string();
    let endpoint = endpoint.join("/");
    tokio::spawn(async move {
        let (client, _) = listener.accept().await.unwrap();
        client.set_nodelay(true).unwrap();
        let client = tokio_tungstenite::accept_async(client).await.unwrap();
        let (chrome, _) = tokio_tungstenite::connect_async_with_config(upstream, None, true)
            .await
            .unwrap();
        let (mut to_client, mut from_client) = client.split();
        let (mut to_chrome, mut from_chrome) = chrome.split();
        let (queue, mut held) = tokio::sync::mpsc::unbounded_channel::<(_, Message)>();
        let parse = |message: &Message| -> Value {
            message
                .to_text()
                .ok()
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or_default()
        };
        let ask = async {
            while let Some(Ok(message)) = from_client.next().await {
                traffic.lock().unwrap().command(&parse(&message));
                if to_chrome.send(message).await.is_err() {
                    break;
                }
            }
        };
        let hold = async {
            while let Some(Ok(message)) = from_chrome.next().await {
                let _ = queue.send((tokio::time::Instant::now() + DELAY, message));
            }
        };
        let answer = async {
            while let Some((due, message)) = held.recv().await {
                tokio::time::sleep_until(due).await;
                traffic.lock().unwrap().answer(&parse(&message));
                if to_client.send(message).await.is_err() {
                    break;
                }
            }
        };
        tokio::select! { () = ask => {}, () = hold => {}, () = answer => {} }
    });
    endpoint
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn a_click_takes_few_round_trips_and_no_input_overtakes_an_answer() {
    let fixture = HttpFixture::html(
        "<button id=go onclick=\"document.body.insertAdjacentHTML('beforeend','<p>Thanks</p>')\">Go</button><input id=name>",
    )
    .await;
    let distant = Distant::open(&fixture.url).await;
    let page = &distant.page;

    let click = page
        .locator("text:Go")
        .click()
        .expect(Expectation::visible("text:Thanks"));
    let (receipt, traffic) = distant.count(click).await;
    receipt.unwrap();
    // Two that find no "Thanks", one that finds the button, one for a frame
    // of rest, the pointer's three, the check before the press, "Thanks".
    // One to spare: a command can leave just after an answer it did not need.
    assert!(traffic.trips() <= 10, "{:?}", traffic.sent);
    let order = ["mouseMoved", "mousePressed", "mouseReleased"].map(|kind| traffic.trip_of(kind));
    assert!(order[0] + 1 < order[1], "checked again: {:?}", traffic.sent);
    assert!(order[1] < order[2], "{:?}", traffic.sent);

    let (receipt, traffic) = distant.count(page.locator("#go").click()).await;
    receipt.unwrap();
    assert!(
        traffic.trip_of("mouseMoved") <= 4,
        "one lookup and one frame: {:?}",
        traffic.sent
    );

    let handle = page.locator("#go").element().await.unwrap();
    let (receipt, traffic) = distant.count(handle.click()).await;
    receipt.unwrap();
    assert!(traffic.trip_of("mouseMoved") <= 5, "{:?}", traffic.sent);

    let fill = page.act(eoka::Action::Fill {
        target: "#name".into(),
        value: "Ava".into(),
        input_mode: Some(eoka::InputMode::Bulk),
    });
    let (receipt, traffic) = distant.count(fill).await;
    receipt.unwrap();
    assert!(traffic.trips() <= 6, "{:?}", traffic.sent);
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn a_miss_asks_for_closed_roots_and_frames_together_and_still_finds_both() {
    let fixture = HttpFixture::html(
        "<div id=host></div><iframe srcdoc='<b>Framed</b>'></iframe><script>host.attachShadow({mode:'closed'}).innerHTML='<i>Sealed</i><b>Sealed too</b>'</script>",
    )
    .await;
    let distant = Distant::open(&fixture.url).await;
    let page = &distant.page;
    page.wait_until(Expectation::visible("text:Framed"))
        .await
        .unwrap();
    let (found, _) = distant
        .count(page.locator("text:Sealed").first().exists())
        .await;
    assert!(found.unwrap());
    // Closed roots answer before frames.
    let bold = page.locator("b").element().await.unwrap();
    assert_eq!(bold.text().await.unwrap(), "Sealed too");

    page.eval("host.remove()").discard().await.unwrap();
    let (found, traffic) = distant.count(page.locator("u").exists()).await;
    assert!(!found.unwrap());
    // The document, then closed roots and frames, then the one child frame,
    // which is searched the same way but has no frames of its own to list.
    assert!(traffic.trips() <= 5, "{:?}", traffic.sent);
    let bold = page.locator("b").element().await.unwrap();
    assert_eq!(bold.text().await.unwrap(), "Framed");
}

#[tokio::test]
#[ignore = "requires Chrome; delayed connection"]
async fn a_target_that_moves_or_is_covered_as_the_pointer_arrives_is_pressed_only_where_it_is() {
    let fixture = HttpFixture::html(
        "<style>body{margin:0}button{position:absolute;left:20px;width:100px;height:40px}#cover{position:absolute;inset:0;display:none}</style>
        <button id=shy style=top:20px>Shy</button><button id=under style=top:20px;z-index:-1>Under</button>
        <button id=hidden style=top:300px>Hidden</button><div id=cover></div>
        <script>window.hits=[];
        for(const e of [shy,under,hidden,cover])e.addEventListener('mousedown',()=>hits.push(e.id));
        shy.addEventListener('mousemove',()=>{shy.style.top='120px'},{once:true});
        hidden.addEventListener('mousemove',()=>{cover.style.display='block';setTimeout(()=>{cover.style.display='none'},500)},{once:true});
        </script>",
    )
    .await;
    let distant = Distant::open(&fixture.url).await;
    for id in ["shy", "hidden"] {
        let target = distant.page.locator(format!("#{id}").as_str());
        let clicked = target
            .click()
            .expect(Expectation::focused(format!("#{id}").as_str()));
        clicked.await.unwrap();
    }
    let hits: Vec<String> = distant.page.eval("hits").await.unwrap();
    assert_eq!(hits, ["shy", "hidden"]);
}
