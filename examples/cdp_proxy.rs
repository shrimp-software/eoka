//! Launch a stealth browser and serve a loopback CDP endpoint for other
//! clients. Prints the WebSocket and HTTP URLs, then serves until stdin
//! closes or `--stop-file PATH` exists.
//!
//! cargo run --example `cdp_proxy` -- [--visible] [--chrome PATH]
//!     [--chrome-arg ARG]... [--pass-through | --forward-runtime]
//!     [--log path.jsonl] [--stop-file PATH]

use eoka::cdp::CdpProxyOptions;
use eoka::{Browser, Result};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let args: Vec<String> = std::env::args().collect();
    let value_of = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
    };
    let visible = args.iter().any(|a| a == "--visible");
    let mut config = if visible {
        eoka::BrowserConfig::visible()
    } else {
        eoka::BrowserConfig::default()
    };
    config.launch.chrome_path = value_of("--chrome").map(Into::into);
    // The proxy reaches Chrome through a DevTools port.
    config.launch.extra_args = std::iter::once("--remote-debugging-port=0".to_owned())
        .chain(
            args.iter()
                .enumerate()
                .filter(|(_, a)| *a == "--chrome-arg")
                .filter_map(|(i, _)| args.get(i + 1).cloned()),
        )
        .collect();
    let browser = Browser::launch().config(config).await?;
    let runtime = if args.iter().any(|a| a == "--forward-runtime") {
        eoka::cdp::RuntimeMode::Forward
    } else {
        eoka::cdp::RuntimeMode::Emulate
    };
    let mut options = CdpProxyOptions::default();
    options.log_path = value_of("--log").map(Into::into);
    options.mode = if args.iter().any(|a| a == "--pass-through") {
        eoka::cdp::ProxyMode::PassThrough
    } else {
        eoka::cdp::ProxyMode::Stealth { runtime }
    };
    let proxy = browser.serve_cdp(options).await?;
    println!("{}", proxy.ws_url());
    println!("{}", proxy.http_url());
    match value_of("--stop-file") {
        Some(stop) => {
            while !std::path::Path::new(stop).exists() {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
        None => {
            let _ = tokio::task::spawn_blocking(|| {
                let mut sink = String::new();
                while std::io::stdin().read_line(&mut sink).is_ok_and(|n| n > 0) {}
            })
            .await;
        }
    }
    drop(proxy);
    browser.close().await
}
