//! eoka's scripts stay in its isolated world of each frame, so that only the
//! first look at a document carries them.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use eoka::{Action, Browser, Expectation, FrameId, LocatorSpec, Page};
use futures_util::future::try_join_all;
use serde_json::{json, Value};

use crate::compression::{tunnel, Tunnel};
use crate::support::{self, HttpFixture, Response};

/// The most that one [`look`] may take, both ways. It takes about 4 KB, and the
/// scripts it runs are over 60 KB.
const REPEATED: usize = 10_000;

/// A page counted byte by byte, both ways, over an uncompressed connection.
struct Counted {
    owner: Browser,
    browser: Browser,
    bytes: Arc<AtomicUsize>,
}

impl Counted {
    /// Connects as `mode` says: in stealth eoka holds a session on every
    /// cross-site frame, otherwise each look attaches one of its own.
    async fn start(mode: eoka::Mode) -> Self {
        let owner = support::launch(|config| {
            config.mode = eoka::Mode::Plain;
            config.launch.extra_args.push("--site-per-process".into());
        })
        .await;
        let address = owner.endpoint().unwrap().split('/').nth(2).unwrap();
        let link = tunnel(address.to_owned()).await;
        let Tunnel {
            port,
            bytes,
            one_way,
            ..
        } = link;
        one_way.store(0, Ordering::Relaxed);
        let browser = match mode {
            eoka::Mode::Stealth(stealth) => {
                Browser::connect(port).stealth(stealth, eoka::Viewport::default())
            }
            _ => Browser::connect(port),
        }
        .await
        .unwrap();
        Self {
            owner,
            browser,
            bytes,
        }
    }

    /// Bytes that `look` takes, with what it leaves to be cleaned up behind it.
    async fn of(&self, look: impl std::future::Future<Output = eoka::Result<bool>>) -> usize {
        self.bytes.store(0, Ordering::Relaxed);
        assert!(look.await.unwrap());
        self.bytes.load(Ordering::Relaxed)
    }

    async fn close(self) {
        self.browser.disconnect().await.unwrap();
        self.owner.close().await.unwrap();
    }
}

/// Looks twice, each time once: whether `target` exists, and whether it shows.
async fn look(page: &Page, target: impl Into<LocatorSpec>) -> eoka::Result<bool> {
    let target = target.into();
    let exists = page.locator(target.clone()).exists().await?;
    page.wait_until(Expectation::visible(target)).await?;
    Ok(exists)
}

async fn fill(page: &Page, text: &str) -> eoka::Result<bool> {
    let input = page.locator("input");
    input.fill(text).await?;
    Ok(input.element().await?.value().await? == text)
}

async fn reload(page: &Page) {
    page.act(Action::reload()).await.unwrap();
}

fn in_frame(frame: &FrameId, text: &str) -> LocatorSpec {
    LocatorSpec::text(text).in_frame(frame.clone())
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn only_the_first_look_at_a_document_carries_the_scripts() {
    let fixture = HttpFixture::start(|request| async move {
        Response::html(&format!(
            "<button onclick=\"this.textContent='Done'\">Buy {}</button><input value=x>",
            request.target.trim_start_matches('/')
        ))
    })
    .await;
    let counted = Counted::start(eoka::Mode::Plain).await;
    let page = counted.browser.new_blank_page().await.unwrap();
    // Every document is looked at right after it arrived, by a navigation
    // within the site, a reload, the page itself, and to another site.
    let other = fixture.url.replace("127.0.0.1", "localhost");
    for (step, site) in [&fixture.url, &fixture.url, &other, &fixture.url]
        .into_iter()
        .enumerate()
    {
        let text = format!("text:Buy {step}");
        page.goto(format!("{site}{step}")).await.unwrap();
        assert!(look(&page, text.as_str()).await.unwrap());
        for _ in 0..3 {
            let bytes = counted.of(look(&page, text.as_str())).await;
            assert!(bytes < REPEATED, "{bytes} bytes at {site}{step}");
        }
        reload(&page).await;
        assert!(look(&page, text.as_str()).await.unwrap());
        page.eval::<()>("location.href = '/moved'")
            .discard()
            .await
            .unwrap();
        let moved = Expectation::visible("role:button:Buy moved");
        page.wait_until(moved).await.unwrap();
        let bytes = counted.of(look(&page, "role:button:Buy moved")).await;
        assert!(bytes < REPEATED, "{bytes} bytes after the page moved");
    }
    // What a step reads besides is kept too.
    assert!(fill(&page, "one").await.unwrap());
    let bytes = counted.of(fill(&page, "two")).await;
    assert!(bytes < 25_000, "{bytes} bytes for a repeated fill");
    counted.close().await;
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn looks_at_once_in_frames_that_navigate_find_what_is_there() {
    let fixture = HttpFixture::start(|request| async move {
        let name = request.target.trim_start_matches('/').to_owned();
        if name.is_empty() {
            return Response::html(
                "<p>Top</p><iframe id=near src=/near></iframe><iframe id=far></iframe>
                 <script>document.getElementById('far').src =
                    location.href.replace('127.0.0.1', 'localhost') + 'far'</script>",
            );
        }
        // The text sits in a closed shadow root.
        Response::html(&format!(
            "<div id=host></div><script>document.getElementById('host')
                .attachShadow({{mode: 'closed'}}).innerHTML = '<p>In {name}</p>'</script>"
        ))
    })
    .await;
    let counted = Counted::start(eoka::Mode::Stealth(eoka::Stealth::default())).await;
    let page = counted.browser.new_page(&fixture.url).await.unwrap();
    for name in ["near", "far"] {
        let shown = Expectation::visible(format!("text:In {name}").as_str());
        page.wait_until(shown).await.unwrap();
    }
    let owned = |id: &'static str| {
        let page = &page;
        async move {
            let frames = page.frames().await.unwrap();
            let of = |f: &&eoka::FrameSession| f.info.url.as_str().ends_with(id);
            frames.iter().find(of).unwrap().info.id.clone()
        }
    };
    let (near, far) = (owned("near").await, owned("far").await);
    for (frame, id, name) in [(&near, "near", "near"), (&far, "far", "far")] {
        let looks = (0..8).map(|_| async {
            let text = in_frame(frame, &format!("In {name}"));
            look(&page, text).await
        });
        assert_eq!(try_join_all(looks).await.unwrap(), [true; 8]);
        let text = in_frame(frame, &format!("In {name}"));
        let bytes = counted.of(look(&page, text)).await;
        // The lookup of closed roots reads the document's nodes each time.
        assert!(bytes < 3 * REPEATED, "{bytes} bytes in {name}");

        // The frame moves to the other's site and process.
        let host = if id == "near" {
            "localhost"
        } else {
            "127.0.0.1"
        };
        let url = fixture.url.replace("127.0.0.1", host);
        let source = format!("document.getElementById('{id}').src = '{url}swapped-{id}'");
        page.eval::<()>(source.as_str()).discard().await.unwrap();
        let text = in_frame(frame, &format!("In swapped-{id}"));
        page.wait_until(Expectation::visible(text.clone()))
            .await
            .unwrap();
        assert!(look(&page, text).await.unwrap());
    }
    counted.close().await;
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn two_clients_of_one_page_keep_their_scripts_apart() {
    let fixture = HttpFixture::html("<button>Buy</button><p>Text</p>").await;
    let counted = Counted::start(eoka::Mode::Plain).await;
    let page = counted.browser.new_page(&fixture.url).await.unwrap();
    let theirs = counted.owner.attach_page(page.target_id()).await.unwrap();
    let looks = |page: Page| async move {
        try_join_all((0..6).map(|_| look(&page, "role:button:Buy"))).await
    };
    for _ in 0..3 {
        let (ours, others) = tokio::join!(looks(page.clone()), looks(theirs.clone()));
        assert_eq!(
            (ours.unwrap(), others.unwrap()),
            (vec![true; 6], vec![true; 6])
        );
        let bytes = counted.of(look(&page, "role:button:Buy")).await;
        assert!(bytes < REPEATED, "{bytes} bytes beside another client");
        // Nor does the page see any of it.
        let seen = "Object.getOwnPropertyNames(window).filter(name => /eoka/i.test(name))";
        assert!(page.eval::<Vec<String>>(seen).await.unwrap().is_empty());
        // The other client's navigation replaces both clients' worlds.
        reload(&theirs).await;
    }

    // Chrome gives all who ask for a world of one name the same world, so the
    // names in it must tell the clients apart.
    assert!(looks(page.clone()).await.is_ok());
    let session = theirs.session();
    let frame = json!({"frameId": page.target_id().as_str(), "worldName": "eoka"});
    let world: Value = session
        .send("Page.createIsolatedWorld", &frame)
        .await
        .unwrap();
    let ask = json!({
        "contextId": world["executionContextId"], "returnByValue": true,
        "expression": "Object.getOwnPropertyNames(globalThis)
            .filter(name => name.startsWith('__eoka_') && typeof globalThis[name] === 'function')",
    });
    let kept: Value = session.send("Runtime.evaluate", &ask).await.unwrap();
    let kept = kept["result"]["value"].as_array().unwrap();
    assert!(!kept.is_empty());
    for name in kept {
        let client = name.as_str().unwrap().split('_').nth(3).unwrap();
        assert!(client.len() > 8, "{name} may be another client's");
    }
    counted.close().await;
}

/// Chrome's description of this page is about 2 MB. A search that finds nothing
/// must not ask for it only to learn that no closed shadow root is left.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_miss_on_a_large_page_does_not_fetch_the_page() {
    let fixture = HttpFixture::start(|request| async move {
        let rows = "<div class=row><span title=x>a b</span><button>ok</button></div>".repeat(2_000);
        let more = match request.target.as_str() {
            "/closed" => "<div><template shadowrootmode=closed><b id=hidden>Hidden</b></template>",
            // A field's own shadow tree, an open one and an iframe hide nothing.
            _ => {
                "<input value=x><iframe srcdoc='<p>in'></iframe>\
                 <div><template shadowrootmode=open><p>open</p></template></div>"
            }
        };
        Response::html(&format!("<!doctype html><body>{rows}{more}"))
    })
    .await;
    for mode in [eoka::Mode::default(), eoka::Mode::Plain] {
        let counted = Counted::start(mode).await;
        let page = counted.browser.new_page(&fixture.url).await.unwrap();
        // The first look at a document carries the scripts.
        assert!(look(&page, "css:.row span[title]:not(.row ~ .row *)")
            .await
            .unwrap());
        let miss = async { Ok(!page.locator("#hidden").exists().await?) };
        let bytes = counted.of(miss).await;
        assert!(bytes < 100_000, "{bytes} bytes");

        page.goto(format!("{}closed", fixture.url)).await.unwrap();
        assert!(page.locator("#hidden").exists().await.unwrap());
        // One that is attached later is found too.
        page.goto(&fixture.url).await.unwrap();
        assert!(!page.locator("#hidden").exists().await.unwrap());
        page.eval::<()>(
            "document.body.appendChild(document.createElement('div'))\
             .attachShadow({mode:'closed'}).innerHTML = '<b id=hidden>Hidden</b>'",
        )
        .discard()
        .await
        .unwrap();
        page.wait_until(Expectation::visible("#hidden"))
            .await
            .unwrap();
        counted.close().await;
    }
}
