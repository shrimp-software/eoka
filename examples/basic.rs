//! Basic usage example for eoka
//!
//! Run with: cargo run --example basic
//! Or visible: cargo run --example basic -- --visible

use eoka::{Browser, Expectation, Result};
use std::time::Duration;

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

    // Create a new page and navigate to example.com. new_page (like goto)
    // returns once the navigation has committed and the document is interactive, so
    // no sleep is needed; to wait for content that arrives later, wait for
    // that content with page.wait_until(Expectation::...).
    println!("Creating page and navigating to example.com...");
    let page = browser.new_page("https://example.com").await?;
    page.wait_until(Expectation::visible("text:Example Domain"))
        .timeout(Duration::from_secs(10))
        .await?;

    // Get page info
    let url = page.url().await?;
    let title = page.title().await?;
    println!("URL: {url}");
    println!("Title: {title}");

    // Get page text
    let text = page.text().await?;
    println!(
        "Page text (first 200 chars): {}",
        text.chars().take(200).collect::<String>()
    );

    // Take a screenshot
    let screenshot = page.screenshot().await?;
    std::fs::write("example_screenshot.png", screenshot)?;
    println!("Screenshot saved to example_screenshot.png");

    // Clean up
    println!("Closing browser...");
    browser.close().await?;

    println!("Done!");
    Ok(())
}
