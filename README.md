# eoka

[![crates.io](https://img.shields.io/crates/v/eoka.svg)](https://crates.io/crates/eoka)
[![docs.rs](https://docs.rs/eoka/badge.svg)](https://docs.rs/eoka)
[![CI](https://github.com/shrimp-software/eoka/actions/workflows/ci.yml/badge.svg)](https://github.com/shrimp-software/eoka/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Stealth browser automation in Rust. eoka drives a real Chrome over its own
CDP transport, with no WebDriver, Node or Playwright in between, and passes
bot detection without the bloat.

- **Stealth by default.** Native-shaped evasions patched onto prototypes, a
  CDP command filter that keeps `Runtime.enable` and friends off the wire,
  locators that run in an isolated world, and human-paced pointer and key input.
- **Actions you can trust.** Strict locators, actionability checks, one
  deadline per action and receipts that say whether input was sent and whether
  the expected result was seen. Nothing is replayed after dispatch.
- **Many sessions.** Isolated browser contexts inside one Chrome, or a warm
  pool of pre-launched browsers with their own fingerprints.
- **Small.** Hand-written CDP schemas and a dozen dependencies.

## Install

Rust 1.85 or newer, and Chrome or Chromium installed.

```toml
[dependencies]
eoka = "0.26"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

## Quick start

```rust,no_run
use eoka::{ActionOptions, Browser, Expectation, LocatorSpec, Result};

#[tokio::main]
async fn main() -> Result<()> {
    let browser = Browser::launch().await?;
    let page = browser.new_page("data:text/html,<input id=name><button onclick=\"document.body.dataset.done=1\">Save</button>").await?;
    page.fill("#name", "hello").await?;
    let receipt = page.locator("button").click(ActionOptions::expecting(
        Expectation::Visible { target: LocatorSpec::css("body[data-done]") },
    )).await?;
    assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);

    let png = page.screenshot().await?;
    std::fs::write("screenshot.png", png)?;

    browser.close().await?;
    Ok(())
}
```

## A login flow with human input

```rust,no_run
use eoka::{Action, ActionOptions, Browser, Expectation, InputMode, LocatorSpec, Result};
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<()> {
    let browser = Browser::launch().await?;
    let page = browser.new_page("https://example.com/login").await?;

    // human: true and InputMode::Human pace pointer and key input like a person.
    let human_click = |text: &str| Action::Click { target: LocatorSpec::text(text), human: true, double: false };
    let human_fill = |selector: &str, value: &str| Action::Fill {
        target: LocatorSpec::css(selector),
        value: value.into(),
        input_mode: InputMode::Human,
    };

    page.act(human_click("Sign In"), ActionOptions::expecting(
        Expectation::Visible { target: LocatorSpec::css("#email") },
    )).await?;
    page.wait_for_visible("#email", Duration::from_secs(10)).await?;
    page.act(human_fill("#email", "user@example.com"), page.action_options()).await?;
    page.act(human_fill("#password", "secret123"), page.action_options()).await?;
    page.act(human_click("Log In"), ActionOptions::expecting(
        Expectation::Text { target: LocatorSpec::css("#welcome"), value: "Welcome back".into(), contains: true },
    )).await?;

    browser.close().await?;
    Ok(())
}
```

## Guide

| Topic | Covers |
|---|---|
| [Actions and input](https://github.com/shrimp-software/eoka/blob/main/docs/actions.md) | How actions and receipts work, finding elements, clicking, typing, waiting, element handles, keyboard, drags, retry |
| [Pages, JavaScript and capture](https://github.com/shrimp-software/eoka/blob/main/docs/pages.md) | Navigation, `eval`/`eval_fn`, frames, dialogs, viewport, screenshots, native recording |
| [Network, cookies and downloads](https://github.com/shrimp-software/eoka/blob/main/docs/network.md) | Cookies and saved sessions, extra headers, request capture, bounded fetch, downloads, Fetch interception |
| [Browsers, tabs and sessions](https://github.com/shrimp-software/eoka/blob/main/docs/browser.md) | Launching, tabs, browser contexts, `BrowserPool`, attaching to a running Chrome, serving CDP to Playwright and Puppeteer |
| [Configuration and launch](https://github.com/shrimp-software/eoka/blob/main/docs/configuration.md) | `BrowserConfig`, stealth and plain modes, profiles, proxies, Chrome paths, sandbox and runtime directories |

The full API is on [docs.rs](https://docs.rs/eoka), and every release is in
the [CHANGELOG](CHANGELOG.md). Runnable programs live in
[`examples/`](examples): `cargo run --example basic`.

## Detection results

eoka's stealth is measured every night against public detectors and 30
bot-protected sites, next to Patchright and nodriver, on the
[eoka-tools scoreboard](https://github.com/shrimp-software/eoka-tools/tree/scoreboard).
As of 0.23, CreepJS reports 0% headless, 0% stealth and no lies in headless
and headed launches, Sannysoft passes every row, and the rebrowser bot
detector passes 6/6.

Most detection comes from CDP leaks rather than JavaScript: `Runtime.enable`
alone makes a page's `console` observable. eoka refuses those commands at the
transport, evaluates in isolated worlds, and changes only the APIs where Chrome
reports something a real install would not.

## Ecosystem

[eoka-tools](https://github.com/shrimp-software/eoka-tools) builds the agent
layer on eoka: a CLI with an agent skill, an MCP server, Node, Go and Rust
SDKs, a YAML runner and CAPTCHA solvers.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Security reports go to
[SECURITY.md](SECURITY.md).

## License

MIT
