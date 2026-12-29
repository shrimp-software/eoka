//! Key combinations as pages see them.

use crate::support::{self, HttpFixture};
use std::time::Duration;

use eoka::{stealth::Human, Action, Browser, Expectation, Mode, Page, Stealth};

/// Notes every key event, and which keys are down, as `VueUse`'s `useMagicKeys`
/// and Directus do: these run a shortcut once all of its keys are down and
/// never look at `ctrlKey`.
const TRACKER: &str = "<!doctype html><input id=field value=text><p id=saved>0</p><p id=held>0</p><script>
    const log = [], down = new Set();
    for (const type of ['keydown', 'keyup']) addEventListener(type, e => {
        log.push(`${type === 'keydown' ? '+' : '-'}${e.code}:${(e.ctrlKey ? 'c' : '') + (e.altKey ? 'a' : '') + (e.shiftKey ? 's' : '')}:${e.location}${e.repeat ? 'r' : ''}${e.isTrusted ? '' : '!'}`);
        down[type === 'keydown' ? 'add' : 'delete'](e.key.toLowerCase());
        held.textContent = down.size;
        if (type === 'keyup') return;
        if (down.has('control') && down.has('s')) {
            e.preventDefault();
            saved.textContent = +saved.textContent + 1;
            if (location.hash === '#dialog') alert('Saved');
            if (location.hash === '#busy') for (const end = Date.now() + 1500; Date.now() < end;);
            if (location.hash === '#leave') location.search = '?left';
            if (location.hash === '#close') close();
        }
    });
    field.focus();
</script>";

const SAVE: [&str; 4] = [
    "+ControlLeft:c:1",
    "+KeyS:c:0",
    "-KeyS:c:0",
    "-ControlLeft::1",
];

async fn browsers() -> [Browser; 2] {
    let plain = support::pinned(|config| config.mode = Mode::Plain);
    let stealth = support::pinned(|config| config.mode = Mode::Stealth(Stealth::default()));
    [plain.await.unwrap(), stealth.await.unwrap()]
}

async fn log(page: &Page) -> Vec<String> {
    page.eval("log.splice(0)").await.unwrap()
}

/// Waits until no key is down in the page, and returns the events it saw.
async fn all_released(page: &Page) -> Vec<String> {
    page.wait_until(Expectation::text("#held", "0"))
        .await
        .unwrap();
    log(page).await
}

// Regression: only the letter was sent, with a flag, so apps that follow the
// keys that are down ignored the shortcut while eoka reported success.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_shortcut_presses_its_modifiers_too() {
    let fixture = HttpFixture::html(TRACKER).await;
    for browser in browsers().await {
        let page = browser.new_page(&fixture.url).await.unwrap();
        page.act(Action::press_key("Control+s"))
            .expect(Expectation::text("#saved", "1"))
            .await
            .unwrap();
        assert_eq!(all_released(&page).await, SAVE);
        page.keyboard().press("Ctrl+s").await.unwrap();
        assert_eq!(all_released(&page).await, SAVE);
        Human::new(&page).press_key("Control+s").await.unwrap();
        assert_eq!(all_released(&page).await, SAVE);

        page.act(Action::press_key("Alt+Shift+ArrowUp"))
            .await
            .unwrap();
        assert_eq!(
            all_released(&page).await,
            [
                "+AltLeft:a:1",
                "+ShiftLeft:as:1",
                "+ArrowUp:as:0",
                "-ArrowUp:as:0",
                "-ShiftLeft:a:1",
                "-AltLeft::1"
            ]
        );
        // One key is one key, a modifier too.
        page.act(Action::press_key("Shift")).await.unwrap();
        assert_eq!(
            all_released(&page).await,
            ["+ShiftLeft:s:1", "-ShiftLeft::1"]
        );
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_shortcut_leaves_the_modifiers_the_caller_holds_alone() {
    let fixture = HttpFixture::html(TRACKER).await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let keyboard = page.keyboard();
    keyboard.down("Control").await.unwrap();
    assert_eq!(log(&page).await, SAVE[..1]);
    for _ in 0..2 {
        keyboard.press("Control+s").await.unwrap();
        assert_eq!(log(&page).await, SAVE[1..3]);
    }
    keyboard.press("Control+Shift+ArrowUp").await.unwrap();
    assert_eq!(
        log(&page).await,
        [
            "+ShiftLeft:cs:1",
            "+ArrowUp:cs:0",
            "-ArrowUp:cs:0",
            "-ShiftLeft:c:1"
        ]
    );
    // Still held, and so released once.
    keyboard.up("Control").await.unwrap();
    assert_eq!(log(&page).await, SAVE[3..]);
    assert!(keyboard.up("Control").await.is_err());
    assert!(keyboard.up("Shift").await.is_err());
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_shortcut_cut_short_leaves_no_key_down() {
    let fixture = HttpFixture::html(TRACKER).await;
    for browser in browsers().await {
        let open = async |hash: &str| {
            let page = browser.new_page("about:blank").await.unwrap();
            page.goto(format!("{}{hash}", fixture.url)).await.unwrap();
            page
        };
        let page = open("#dialog").await;
        let receipt = page.act(Action::press_key("Control+s")).await.unwrap();
        assert!(receipt.dialog.is_some(), "{receipt:?}");
        page.handle_dialog(eoka::DialogResponse::Accept)
            .await
            .unwrap();
        let events = all_released(&page).await;
        assert_eq!(events[..2], SAVE[..2], "{events:?}");
        // Nothing is left of it for the next one either.
        page.eval("location.hash = ''").discard().await.unwrap();
        page.act(Action::press_key("Control+s"))
            .expect(Expectation::text("#saved", "2"))
            .await
            .unwrap();

        let page = open("#busy").await;
        let error = page
            .act(Action::press_key("Control+s"))
            .timeout(Duration::from_millis(500))
            .await
            .unwrap_err();
        assert_eq!(error.code(), eoka::ErrorCode::ActionTimeout, "{error}");
        page.act(Action::press_key("a")).await.unwrap();
        let events = all_released(&page).await;
        assert_eq!(events[..2], SAVE[..2], "{events:?}");
        assert!(events.contains(&"-ControlLeft::1".into()), "{events:?}");
        assert!(events.contains(&"+KeyA::0".into()), "{events:?}");

        let page = open("#leave").await;
        page.act(Action::press_key("Control+s"))
            .expect(Expectation::url_contains("left"))
            .await
            .unwrap();
        page.act(Action::press_key("a")).await.unwrap();
        let events = all_released(&page).await;
        assert!(
            events.ends_with(&["+KeyA::0".into(), "-KeyA::0".into()]),
            "{events:?}"
        );
        assert!(
            !events.iter().any(|event| event.starts_with("+Control")),
            "{events:?}"
        );
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_shortcut_that_closes_its_page_is_no_failure() {
    let fixture = HttpFixture::html(TRACKER).await;
    let browser = support::browser().await;
    for raw in [false, true] {
        let page = browser
            .new_page(&format!("{}#close", fixture.url))
            .await
            .unwrap();
        page.wait_until(Expectation::focused("#field"))
            .await
            .unwrap();
        let id = page.target_id().clone();
        if raw {
            page.keyboard().press("Control+s").await.unwrap();
        } else {
            page.act(Action::press_key("Control+s")).await.unwrap();
        }
        let gone = async {
            while browser.tabs().await.unwrap().iter().any(|tab| tab.id == id) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), gone)
            .await
            .unwrap();
    }
    // Keys for a page that is closed already do fail, once eoka knows it.
    let page = browser.new_page(&fixture.url).await.unwrap();
    browser.close_tab(page.target_id()).await.unwrap();
    let refused = async {
        loop {
            if let Err(error) = page.keyboard().press("Control+s").await {
                break error;
            }
        }
    };
    let error = tokio::time::timeout(Duration::from_secs(10), refused)
        .await
        .unwrap();
    assert_eq!(error.code(), eoka::ErrorCode::TargetClosed, "{error}");
    browser.close().await.unwrap();
}
