//! Best Buy add-to-cart example using stealthy automation
//!
//! Run with: cargo run --example bestbuy_cart
//! Or visible: cargo run --example bestbuy_cart -- --visible

use eoka::{
    Action, ActionOptions, Browser, DispatchState, ErrorCode, Expectation, LocatorSpec, Page,
    Result,
};
use std::time::Duration;

const PRODUCT_URL: &str = "https://www.bestbuy.com/product/steelseries-apex-3-full-size-wired-membrane-whisper-quiet-switch-gaming-keyboard-with-10-zone-rgb-backlighting-black/J3LG47VT9S";

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("eoka=debug".parse().unwrap()),
        )
        .init();

    let visible = std::env::args().any(|a| a == "--visible");

    println!("=== Best Buy Add to Cart ===\n");
    println!("Mode: {}", if visible { "visible" } else { "headless" });
    println!("Product URL: {PRODUCT_URL}\n");

    println!("Launching browser...");
    let browser = Browser::launch_with(|c| c.headless = !visible).await?;

    let page = browser.new_page(PRODUCT_URL).await?;

    // Wait for page to fully load and network to settle
    println!("Waiting for page to load...");
    page.wait_for_network_idle(Duration::from_secs(1), Duration::from_secs(15))
        .await?;

    // Handle any cookie consent/privacy banners
    println!("Checking for cookie banners...");
    let _ = click_text_if_present(&page, "Accept").await;
    let _ = click_text_if_present(&page, "Close").await;
    page.wait(Duration::from_millis(500)).await;

    // Take initial screenshot
    let screenshot = page.screenshot().await?;
    std::fs::write("bestbuy_1_loaded.png", screenshot)?;
    println!("Screenshot: bestbuy_1_loaded.png");

    // Check page title to verify we're on the right page
    let title = page.title().await?;
    println!("Page title: {title}");

    if title.contains("Not Found") || title.contains("Error") {
        println!("Product page not found!");
        browser.close().await?;
        return Ok(());
    }

    // Scroll down a bit to get the Add to Cart button area in view
    println!("\nScrolling to Add to Cart section...");
    page.eval("window.scrollBy(0, 300)").discard().await?;
    page.wait(Duration::from_millis(500)).await;

    // Look for the Add to Cart button - Best Buy uses various selectors
    let add_to_cart_selectors = [
        "[data-button-state='ADD_TO_CART']",
        "button.add-to-cart-button",
        "button[data-sku-id]",
        ".fulfillment-add-to-cart-button button",
        ".add-to-cart-button",
    ];

    println!("Looking for Add to Cart button...");

    let mut clicked = false;

    let expected: eoka::Expectation =
        serde_json::from_str(&std::env::var("EOKA_CART_CONFIRMATION").map_err(|_| {
            eoka::Error::cdp_msg(
                "Set EOKA_CART_CONFIRMATION to the JSON expectation for a new cart confirmation",
            )
        })?)?;

    // First try specific selectors
    for selector in &add_to_cart_selectors {
        if let Ok(elem) = page.find(selector).await {
            println!("Found button with selector: {selector}");

            // Check if visible
            if elem.is_visible().await.unwrap_or(false) {
                println!("Button is visible, scrolling into view...");
                elem.scroll_into_view().await?;
                page.wait(Duration::from_millis(300)).await;

                // Take screenshot before click
                let screenshot = page.screenshot().await?;
                std::fs::write("bestbuy_2_before_click.png", screenshot)?;
                println!("Screenshot: bestbuy_2_before_click.png");

                // Use human-like click for stealth
                println!("Clicking Add to Cart...");
                human_click(&page, LocatorSpec::css(*selector), &expected).await?;
                clicked = true;
                break;
            }
        }
    }

    // Fallback: try clicking by text
    if !clicked {
        println!("Trying to find button by text...");
        if let Ok(elem) = page.find_by_text("Add to Cart").await {
            if elem.is_visible().await.unwrap_or(false) {
                println!("Found visible 'Add to Cart' text element");
                elem.scroll_into_view().await?;
                page.wait(Duration::from_millis(300)).await;

                let screenshot = page.screenshot().await?;
                std::fs::write("bestbuy_2_before_click.png", screenshot)?;

                human_click(&page, LocatorSpec::text("Add to Cart"), &expected).await?;
                clicked = true;
            }
        }
    }

    if !clicked {
        println!("Could not find clickable Add to Cart button!");
        let screenshot = page.screenshot().await?;
        std::fs::write("bestbuy_error.png", screenshot)?;
        println!("Error screenshot saved: bestbuy_error.png");

        let state = page.debug_state().await?;
        println!("Page state: {state:?}");

        browser.close().await?;
        return Ok(());
    }

    // Wait for cart update / modal to appear
    println!("\nWaiting for cart response...");
    page.wait(Duration::from_secs(3)).await;

    // Take screenshot after clicking
    let screenshot = page.screenshot().await?;
    std::fs::write("bestbuy_3_clicked.png", screenshot)?;
    println!("Screenshot: bestbuy_3_clicked.png");

    // Check for success indicators
    let page_text = page.text().await?;
    let success_indicators = [
        "Added to Cart",
        "added to cart",
        "Go to Cart",
        "View Cart",
        "Continue Shopping",
        "item in cart",
    ];

    let mut success = false;
    for indicator in &success_indicators {
        if page_text.to_lowercase().contains(&indicator.to_lowercase()) {
            println!("\n✓ Success! Found: '{indicator}'");
            success = true;
            break;
        }
    }

    // Check if a modal appeared and handle it
    if page.find_by_text("Go to Cart").await.is_ok() || page.find_by_text("View Cart").await.is_ok()
    {
        println!("Cart modal detected!");

        // Option to go to cart
        if click_text_if_present(&page, "Go to Cart").await? {
            println!("Clicking 'Go to Cart'...");
            page.wait(Duration::from_secs(2)).await;
        } else if click_text_if_present(&page, "View Cart").await? {
            println!("Clicking 'View Cart'...");
            page.wait(Duration::from_secs(2)).await;
        }
    }

    // Final screenshot
    let screenshot = page.screenshot().await?;
    std::fs::write("bestbuy_4_final.png", screenshot)?;
    println!("Screenshot: bestbuy_4_final.png");

    // Get final URL
    let final_url = page.url().await?;
    println!("\nFinal URL: {final_url}");

    if final_url.contains("cart") {
        println!("\n✓ Successfully navigated to cart!");
        success = true;
    }

    if success {
        println!("\n=============================");
        println!("  ADD TO CART SUCCESSFUL!");
        println!("=============================");
    } else {
        println!("\n⚠ Could not confirm cart addition - check screenshots");
    }

    // Keep browser open if visible mode
    if visible {
        println!("\nBrowser staying open for 60s - press Ctrl+C to close early...");
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }

    browser.close().await?;
    println!("\nDone!");

    Ok(())
}

/// Click the first match with human-like motion (as `find`/`find_by_text`
/// picked it) and require `expected` to become true.
async fn human_click(page: &Page, target: LocatorSpec, expected: &Expectation) -> Result<()> {
    let action = Action::Click {
        target: LocatorSpec {
            index: Some(0),
            ..target
        },
        human: true,
        double: false,
    };
    let options = ActionOptions {
        expect: Some(expected.clone()),
        ..page.action_options()
    };
    page.act(action, options).await?;
    Ok(())
}

/// Click an element by text if it is there and actionable right now.
/// `Ok(false)` means it was skipped and no click was sent.
async fn click_text_if_present(page: &Page, text: &str) -> Result<bool> {
    let action = Action::Click {
        target: LocatorSpec::text(text),
        human: false,
        double: false,
    };
    let options = ActionOptions {
        wait_for_target: false,
        ..page.action_options()
    };
    match page.explore(action, options).await {
        Ok(_) => Ok(true),
        Err(error)
            if error
                .receipt()
                .is_some_and(|receipt| receipt.dispatch == DispatchState::NotSent) =>
        {
            Ok(false)
        }
        Err(error) if error.code() == ErrorCode::ElementNotFound => Ok(false),
        Err(error) => Err(error),
    }
}
