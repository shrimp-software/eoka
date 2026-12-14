# eoka

[![crates.io](https://img.shields.io/crates/v/eoka.svg)](https://crates.io/crates/eoka)
[![docs.rs](https://docs.rs/eoka/badge.svg)](https://docs.rs/eoka)
[![CI](https://github.com/shrimp-software/eoka/actions/workflows/ci.yml/badge.svg)](https://github.com/shrimp-software/eoka/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Stealth browser automation in Rust. eoka drives a real Chrome over its own
CDP transport, with no WebDriver, Node or Playwright in between, and looks
like a plain Chrome to the public bot detectors.

- **Stealth by default.** Native-shaped evasions patched onto prototypes, a
  CDP command filter that keeps `Runtime.enable` and friends off the wire,
  locators that run in an isolated world, and human-paced pointer and key input.
- **Actions you can trust.** Strict locators, actionability checks, one
  deadline per action and receipts that say whether input was sent and whether
  the expected result was seen. Nothing is replayed after dispatch.
- **Many sessions.** Isolated browser contexts inside one Chrome, or a warm
  pool of pre-launched browsers, each with a fresh profile.
- **Small.** Hand-written CDP schemas and a dozen dependencies.

## Install

Rust 1.85 or newer, and Chrome or Chromium installed. As root (containers,
CI), set `EOKA_NO_SANDBOX=1`.

```toml
[dependencies]
eoka = "0.27"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

## Quick start

```rust,no_run
use eoka::{Browser, Expectation, Result};

#[tokio::main]
async fn main() -> Result<()> {
    let browser = Browser::launch().await?;
    let page = browser.new_page("data:text/html,<input id=name><button onclick=\"document.body.dataset.done=1\">Save</button>").await?;
    page.locator("#name").fill("hello").await?;
    let receipt = page
        .locator("button").click()
        .expect(Expectation::visible("body[data-done]"))
        .await?;
    assert_eq!(receipt.outcome, eoka::ActionOutcome::VerifiedComplete);

    let png = page.screenshot().await?;
    std::fs::write("screenshot.png", png)?;

    browser.close().await?;
    Ok(())
}
```

Every action returns one builder: chain `.expect(..)` to prove the page
reacted, `.human()` for person-like input in plain mode (stealth mode, the
default, already clicks and types like a person), and `.timeout(..)`
for its one deadline, then `.await` it for a receipt.

## A login flow with human input

```rust,no_run
use eoka::{Browser, Expectation, Result};
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<()> {
    let browser = Browser::launch().await?;
    let page = browser.new_page("https://example.com/login").await?;

    page.locator("text:Sign In").click()
        .expect(Expectation::visible("#email"))
        .await?;
    page.locator("#email").fill("user@example.com").await?;
    page.locator("#password").fill("secret123").await?;
    page.locator("role:button:Log In").click()
        .expect(Expectation::text_contains("#welcome", "Welcome back"))
        .timeout(Duration::from_secs(15))
        .await?;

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
[`examples/`](examples): `cargo run --example basic`, or `--example cart` for
an add-to-cart flow against a local fixture.

## Cargo features

Binary patching (`patcher`), the CDP endpoint for Playwright and Puppeteer
(`cdp-proxy`) and native screen recording (`recording`) are default features;
`default-features = false` leaves out the ones you do not use (see
[Configuration](https://github.com/shrimp-software/eoka/blob/main/docs/configuration.md#cargo-features)).

## Detection results

eoka's stealth is measured every night against public detectors and 30
bot-protected sites, next to Patchright and nodriver, on the
[eoka-tools scoreboard](https://github.com/shrimp-software/eoka-tools/tree/scoreboard).
CreepJS reports 0% headless, 0% stealth and no lies, Sannysoft passes every
row, and the rebrowser bot detector passes 6/6. Protected sites are harder:
on December 10, 2026 eoka got through 16 of the 30, headed nodriver 15 and
headed Patchright 14, and Cloudflare and DataDome still block eoka on most
of the sites they guard. Check the scoreboard for current numbers.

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
