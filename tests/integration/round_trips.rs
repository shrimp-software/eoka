//! How often a step waits for a distant Chrome.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use eoka::{Browser, Page};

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
