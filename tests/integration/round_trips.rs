//! How often a step waits for a distant Chrome.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use eoka::{Browser, Expectation, Page};

use crate::compression::tunnel;
use crate::support::{self, HttpFixture};

/// A page of a Chrome 80 ms away.
struct Distant {
    owner: Browser,
    browser: Browser,
    trips: Arc<AtomicUsize>,
}

impl Distant {
    async fn start(mode: eoka::Mode) -> Self {
        let owner = support::launch(|config| {
            config.mode = eoka::Mode::Plain;
            config.launch.extra_args.push("--site-per-process".into());
        })
        .await;
        let address = owner.endpoint().unwrap().split('/').nth(2).unwrap();
        let link = tunnel(address.to_owned()).await;
        let connecting = Browser::connect(link.port);
        let browser = match mode {
            eoka::Mode::Stealth(stealth) => {
                connecting.stealth(stealth, eoka::Viewport::default()).await
            }
            _ => connecting.await,
        };
        Self {
            owner,
            browser: browser.unwrap(),
            trips: link.trips,
        }
    }

    /// The fewest round trips that `step` takes in three runs: what an earlier
    /// step leaves to be cleaned up, or an event of the page, may add one.
    async fn trips<T>(&self, step: impl AsyncFn() -> eoka::Result<T>) -> usize {
        let mut fewest = usize::MAX;
        for _ in 0..3 {
            // Lets what is under way arrive, so that it counts for no step.
            self.browser.tabs().await.unwrap();
            self.trips.store(0, Ordering::Relaxed);
            step().await.unwrap();
            fewest = fewest.min(self.trips.load(Ordering::Relaxed));
        }
        fewest
    }

    async fn close(self) {
        self.browser.disconnect().await.unwrap();
        self.owner.close().await.unwrap();
    }
}

async fn open(distant: &Distant, fixture: &HttpFixture) -> Page {
    distant.browser.new_page(&fixture.url).await.unwrap()
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_navigation_does_not_ask_the_old_document() {
    let fixture = HttpFixture::html("<p>Text</p>").await;
    let distant = Distant::start(eoka::Mode::Plain).await;
    let page = open(&distant, &fixture).await;
    let trips = distant.trips(async || page.goto(&fixture.url).await).await;
    assert!(trips <= 5, "{trips} round trips");
    distant.close().await;
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_look_finds_and_reads_in_one_round_trip() {
    let fixture = HttpFixture::html("<p id=there>Text</p><input value=x>").await;
    for mode in [
        eoka::Mode::Plain,
        eoka::Mode::Stealth(eoka::Stealth::default()),
    ] {
        let distant = Distant::start(mode).await;
        let page = open(&distant, &fixture).await;
        let there = page.locator("#there");
        let visible = Expectation::visible("#there");
        let element = there.element().await.unwrap();
        let steps = [
            (
                "exists",
                distant.trips(async || there.exists().await).await,
                1,
            ),
            (
                "state",
                distant.trips(async || there.state().await).await,
                1,
            ),
            (
                "wait",
                distant
                    .trips(async || page.wait_until(visible.clone()).await)
                    .await,
                1,
            ),
            (
                "text",
                distant.trips(async || element.text().await).await,
                2,
            ),
        ];
        for (step, trips, most) in steps {
            assert!(trips <= most, "{step}: {trips} round trips");
        }
        distant.close().await;
    }
}
