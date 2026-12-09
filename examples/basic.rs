//! Basic usage example for eoka
//!
//! Run with: cargo run --example basic
//! Or visible: cargo run --example basic -- --visible

use eoka::{Browser, Expectation, Result};

const PAGE: &str = "data:text/html,<title>Basic</title><h1>Greeter</h1>\
    <input id=who><button onclick=\"greeting.textContent='Hello, '+who.value+'!'\">Greet</button>\
    <p id=greeting></p>";

#[tokio::main]
async fn main() -> Result<()> {
    // Initialize logging
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let visible = std::env::args().any(|a| a == "--visible");

    println!("Mode: {}", if visible { "visible" } else { "headless" });
    println!("Launching browser...");
    let browser = Browser::launch_with(|c| c.launch.headless = !visible).await?;

    // Get browser version
    let version = browser.version().await?;
    println!("Browser version: {version}");

    // Create a page on a data: URL, so the example needs no network. new_page
    // (like goto) returns once the navigation has committed and the document
    // is interactive, so no sleep is needed; for content that arrives later,
    // wait on page state, such as an action's `.expect(..)`.
    println!("Creating page...");
    let page = browser.new_page(PAGE).await?;

    // Act, and prove the page reacted.
    page.locator("#who").fill("eoka").await?;
    page.locator("button")
        .click()
        .expect(Expectation::text("#greeting", "Hello, eoka!"))
        .await?;

    // Get page info
    let title = page.title().await?;
    println!("Title: {title}");
    let text = page.text().await?;
    println!(
        "Page text (first 200 chars): {}",
        text.chars().take(200).collect::<String>()
    );

    // Clean up
    println!("Closing browser...");
    browser.close().await?;

    println!("Done!");
    Ok(())
}
