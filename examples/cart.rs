//! Add-to-cart flow against a local shop fixture: dismiss a cookie banner,
//! add a product, open the cart and check it, each step proven by an
//! expectation instead of a sleep.
//!
//! Run with: cargo run --example cart
//! Or visible: cargo run --example cart -- --visible

use eoka::{Browser, Expectation};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// The product page. The cart badge updates after a simulated API round
/// trip, so only an expectation proves the click worked.
const PRODUCT: &str = r#"<!doctype html>
<title>Keyboard</title>
<div id="consent">We use cookies. <button id="accept">Accept</button></div>
<h1>Mechanical keyboard</h1>
<p>Cart: <span id="cart-count">0</span></p>
<button id="add">Add to Cart</button>
<a id="go" href="/cart" hidden>Go to Cart</a>
<script>
  accept.onclick = () => consent.remove();
  add.onclick = () => setTimeout(() => {
    const items = JSON.parse(localStorage.cart || "[]");
    items.push("Mechanical keyboard");
    localStorage.cart = JSON.stringify(items);
    document.getElementById("cart-count").textContent = items.length;
    go.hidden = false;
  }, 300);
</script>"#;

const CART: &str = r#"<!doctype html>
<title>Cart</title>
<h1>Your cart</h1>
<ul id="items"></ul>
<script>
  for (const item of JSON.parse(localStorage.cart || "[]")) {
    const li = document.createElement("li");
    li.textContent = item;
    items.append(li);
  }
</script>"#;

/// Serve the two pages on a loopback port until the process exits.
async fn serve() -> std::io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = [0u8; 2048];
                let Ok(read) = socket.read(&mut request).await else {
                    return;
                };
                let head = String::from_utf8_lossy(request.get(..read).unwrap_or_default());
                let path = head.split_whitespace().nth(1).unwrap_or("/");
                let (status, body) = match path {
                    "/" => ("200 OK", PRODUCT),
                    "/cart" => ("200 OK", CART),
                    _ => ("404 Not Found", "not found"),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    Ok(url)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let visible = std::env::args().any(|a| a == "--visible");
    let shop = serve().await?;

    let browser = Browser::launch_with(|c| c.launch.headless = !visible).await?;
    let page = browser.new_page(&format!("{shop}/")).await?;
    println!("Opened {}", page.title().await?);

    // The banner may cover the page: dismiss it and prove it is gone.
    page.locator("#accept")
        .click()
        .expect(Expectation::hidden("#consent"))
        .await?;

    // Stealth clicks are human-paced by default; Ok means the badge really changed.
    let receipt = page
        .locator("role:button:Add to Cart")
        .click()
        .expect(Expectation::text("#cart-count", "1"))
        .timeout(Duration::from_secs(10))
        .await?;
    println!(
        "Added to cart: {:?} in {:?}",
        receipt.outcome, receipt.elapsed
    );

    // Following the link must land on the cart with the item listed.
    page.locator("text:Go to Cart")
        .click()
        .expect(Expectation::all([
            Expectation::url_contains("/cart"),
            Expectation::text_contains("#items", "Mechanical keyboard"),
        ]))
        .await?;
    println!("Cart page: {}", page.url().await?);

    browser.close().await?;
    Ok(())
}
