//! Typing over the selected cell of a spreadsheet, which opens its editor on
//! the first key as AG Grid and Handsontable do.

use crate::support::{self, HttpFixture};
use eoka::{Action, DispatchState, Expectation, InputMode, Mode, Page, Stealth};

/// `#late` opens its editor in a timer, as a framework that renders later;
/// `#deaf` opens none; `#self` writes into the cell without an editor; `#grid`
/// keeps the focus and names its cell.
const SHEET: &str = "<!doctype html><style>td{border:1px solid;width:90px;height:24px}</style>
<div id=grid role=grid tabindex=0 aria-activedescendant=named><div role=row><div role=gridcell id=named aria-readonly=true>n</div></div></div>
<table role=grid><tr role=row>
  <td role=gridcell tabindex=-1 id=a>old</td><td role=gridcell tabindex=-1 id=b></td>
  <td role=gridcell tabindex=-1 id=late></td><td role=gridcell tabindex=-1 id=self></td>
  <td role=gridcell tabindex=-1 id=deaf></td><td role=gridcell tabindex=-1 id=fixed aria-readonly=true>f</td>
</tr></table><input id=other><script>
    let keys = 0;
    addEventListener('keydown', e => {
        keys++;
        const cell = e.target.closest('td');
        if (!cell) return;
        const editor = cell.querySelector('input');
        if (editor) {
            if (e.key !== 'Enter' && e.key !== 'Tab') return;
            e.preventDefault();
            cell.textContent = editor.value;
            (e.key === 'Tab' ? cell.nextElementSibling : cell).focus();
        } else if (e.key.length === 1 && !e.ctrlKey && !e.metaKey) {
            const open = () => { cell.innerHTML = '<input>'; cell.firstChild.focus(); };
            if (cell.id === 'self') cell.append(e.key);
            else if (cell.id === 'late') {
                e.preventDefault();
                setTimeout(() => { open(); cell.firstChild.value = e.key; }, 150);
            } else if (cell.id !== 'deaf' && cell.id !== 'fixed') open();
        }
    });
</script>";

async fn select(page: &Page, id: &str) {
    page.locator(format!("#{id}").as_str())
        .click()
        .await
        .unwrap();
}

/// Text for the focus, a key for each character.
fn typed(text: &str) -> Action {
    Action::insert_text(text)
}

async fn keys(page: &Page) -> u32 {
    page.eval("keys").await.unwrap()
}

// Regression: typing was refused, because the cell itself is no text field.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn typing_over_a_selected_cell_opens_its_editor() {
    let fixture = HttpFixture::html(SHEET).await;
    for mode in [Mode::Plain, Mode::Stealth(Stealth::default())] {
        let browser = support::pinned(|config| config.mode = mode).await.unwrap();
        let page = browser.new_page(&fixture.url).await.unwrap();
        select(&page, "a").await;
        // Tab goes on to the next cell, whose editor its next key opens.
        page.act(typed("12\t34\n")).await.unwrap();
        page.wait_until(Expectation::all([
            Expectation::text("#a", "12"),
            Expectation::text("#b", "34"),
        ]))
        .await
        .unwrap();
        select(&page, "late").await;
        page.act(typed("567\n")).await.unwrap();
        page.wait_until(Expectation::text("#late", "567"))
            .await
            .unwrap();
        select(&page, "self").await;
        page.act(typed("89")).await.unwrap();
        page.wait_until(Expectation::text("#self", "89"))
            .await
            .unwrap();
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn typing_to_a_cell_that_takes_no_text_is_no_success() {
    let fixture = HttpFixture::html(SHEET).await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    // Told before anything is sent: a read-only cell, one that a grid with the
    // focus names, and text without keys.
    let mut bulk = typed("12");
    if let Action::Type { input_mode, .. } = &mut bulk {
        *input_mode = Some(InputMode::Bulk);
    }
    for (focus, action, why) in [
        ("fixed", typed("12"), "read-only"),
        ("grid", typed("12"), "read-only"),
        ("a", bulk, "key by key"),
    ] {
        page.locator(format!("#{focus}").as_str())
            .focus()
            .await
            .unwrap();
        let error = page.act(action).await.unwrap_err();
        assert_eq!(error.code(), eoka::ErrorCode::InputState);
        assert!(error.to_string().contains(why), "{focus}: {error}");
        let receipt = error.receipt().unwrap();
        assert_eq!(receipt.dispatch, DispatchState::NotSent, "{focus}");
        assert_eq!(keys(&page).await, 0, "{focus}");
    }

    // Told by the first key, after which nothing more is sent.
    select(&page, "deaf").await;
    let error = page.act(typed("12")).await.unwrap_err();
    assert_eq!(error.code(), eoka::ErrorCode::InputState);
    assert!(error.to_string().contains("took no text"), "{error}");
    assert_ne!(error.receipt().unwrap().dispatch, DispatchState::NotSent);
    assert!(!error.is_retryable());
    assert_eq!(keys(&page).await, 1);
    browser.close().await.unwrap();
}

// Regression: a cell was waited for as a read-only field until the deadline.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn typing_into_a_cell_by_its_locator_selects_it_first() {
    let fixture = HttpFixture::html(SHEET).await;
    for mode in [Mode::Plain, Mode::Stealth(Stealth::default())] {
        let browser = support::pinned(|config| config.mode = mode).await.unwrap();
        let page = browser.new_page(&fixture.url).await.unwrap();
        // The text of another field stays as it is.
        page.locator("#other").fill("kept").await.unwrap();
        for (cell, text) in [("#a", "12"), ("#late", "567")] {
            let call = page.locator(cell).type_text(format!("{text}\n"));
            let typed = Expectation::text(cell, text);
            call.expect(typed).await.unwrap();
        }
        // `#b` has the focus after the Tab, and gets no second click.
        page.locator("#a").type_text("3\t").await.unwrap();
        page.eval("document.querySelector('#b').onmousedown = () => { b.textContent = 'clicked' }")
            .discard()
            .await
            .unwrap();
        let done = Expectation::text("#b", "4");
        page.locator("#b")
            .type_text("4\n")
            .expect(done)
            .await
            .unwrap();

        // A cell that takes no focus: the text goes nowhere else.
        page.eval("document.querySelector('#deaf').removeAttribute('tabindex')")
            .discard()
            .await
            .unwrap();
        page.locator("#other").focus().await.unwrap();
        let before = keys(&page).await;
        let error = page.locator("#deaf").type_text("9").await.unwrap_err();
        assert_eq!(error.code(), eoka::ErrorCode::InputState, "{error}");
        assert!(!error.is_retryable());
        assert_eq!(keys(&page).await, before);
        page.wait_until(Expectation::value("#other", "kept"))
            .await
            .unwrap();
        browser.close().await.unwrap();
    }
}
