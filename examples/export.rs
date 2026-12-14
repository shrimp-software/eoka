//! Sign in once, keep the session, then walk every page of a list and save it
//! as CSV.
//!
//! Run with: `cargo run --example export -- [URL] [--visible]`
//!
//! It defaults to <https://quotes.toscrape.com>, a public scraping sandbox
//! that accepts any username and password (set `EXPORT_USERNAME` and `EXPORT_PASSWORD` for
//! a real site). The signed-in session is saved to `export-state.json`, so
//! later runs skip the login form. Adapt `ROWS`, `NEXT` and the login
//! selectors to export another site.

use eoka::{Browser, BrowserState, Expectation, Page};

const STATE: &str = "export-state.json";
const SIGNED_IN: &str = "a[href='/logout']";
/// One `[text, author, tags]` row per quote on the current page.
const ROWS: &str = "[...document.querySelectorAll('.quote')].map(quote => [
    quote.querySelector('.text').textContent.trim(),
    quote.querySelector('.author').textContent.trim(),
    [...quote.querySelectorAll('.tag')].map(tag => tag.textContent).join(' '),
])";
/// The next page's URL, or null on the last page.
const NEXT: &str = "document.querySelector('li.next a')?.href ?? null";

async fn sign_in(page: &Page, base: &str) -> eoka::Result<()> {
    let user = std::env::var("EXPORT_USERNAME").unwrap_or_else(|_| "demo".into());
    let password = std::env::var("EXPORT_PASSWORD").unwrap_or_else(|_| "demo".into());
    page.goto(&format!("{base}/login")).await?;
    page.locator("#username").fill(&user).await?;
    page.locator("#password").fill(&password).await?;
    page.locator("input[type=submit]")
        .click()
        .expect(Expectation::visible(SIGNED_IN))
        .await?;
    Ok(())
}

fn csv_field(field: &str) -> String {
    format!("\"{}\"", field.replace('"', "\"\""))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let visible = std::env::args().any(|a| a == "--visible");
    let base = std::env::args()
        .skip(1)
        .find(|a| !a.starts_with("--"))
        .unwrap_or_else(|| "https://quotes.toscrape.com".into());
    let base = base.trim_end_matches('/');

    let browser = Browser::launch_with(|c| c.launch.headless = !visible).await?;
    let page = browser.new_page(base).await?;

    if let Ok(state) = BrowserState::load(STATE) {
        page.restore_state(&state).await?;
    }
    if page.locator(SIGNED_IN).exists().await? {
        println!("Reused the saved session");
    } else {
        sign_in(&page, base).await?;
        page.capture_state().await?.save(STATE)?;
        println!("Signed in and saved the session to {STATE}");
    }

    let mut csv = String::from("text,author,tags\n");
    let mut next = Some(format!("{base}/"));
    let mut pages = 0;
    while let Some(url) = next {
        page.goto(&url).await?;
        let rows: Vec<[String; 3]> = page.eval(ROWS).await?;
        for row in &rows {
            let fields: Vec<String> = row.iter().map(|field| csv_field(field)).collect();
            csv.push_str(&fields.join(","));
            csv.push('\n');
        }
        pages += 1;
        println!("Page {pages}: {} rows", rows.len());
        next = page.eval(NEXT).await?;
    }
    std::fs::write("export.csv", csv)?;
    println!("Wrote export.csv from {pages} pages");
    browser.close().await?;
    Ok(())
}
