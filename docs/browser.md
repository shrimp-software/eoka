# Browsers, tabs and sessions

Part of the [eoka](../README.md) guide. Snippets assume `use eoka::*;` and an async context returning `eoka::Result`.

- [Launching and closing](#launching-and-closing)
- [Tabs](#tabs)
- [Many sessions: browser contexts and a warm pool](#many-sessions-browser-contexts-and-a-warm-pool)
- [Connect to an existing Chrome](#connect-to-an-existing-chrome)
- [Browser ownership and debugging ports](#browser-ownership-and-debugging-ports)
- [Driving eoka from Playwright, Puppeteer or Browser Use (experimental)](#driving-eoka-from-playwright-puppeteer-or-browser-use-experimental)
- [Raw CDP](#raw-cdp)

## Launching and closing

```rust
let browser = Browser::launch().await?;
let browser = Browser::launch_with(|config| {
    config.launch.headless = false; // visible window
    config.proxy = Some(eoka::Proxy::new("http://127.0.0.1:8080"));
}).await?;
let browser = Browser::launch().config(config).await?; // a BrowserConfig
let page = browser.new_page("https://example.com").await?;
for tab in browser.tabs().await? {
    if tab.url.contains("example.com") {
        browser.activate_tab(&tab.id).await?;
    } else {
        browser.close_tab(&tab.id).await?;
    }
}
browser.close().await?;
```

## Tabs

```rust
let page1 = browser.new_page("data:text/html,<title>one</title>").await?;
let page2 = browser.new_page("data:text/html,<title>two</title>").await?;
browser.activate_tab(page1.target_id()).await?;
browser.close_tab(page2.target_id()).await?;
```

Tab ids are `TargetId`s (`TabInfo::id`, `Page::target_id`), a type of their
own like `FrameId`, `SessionId`, `RequestId`, `BrowserContextId` and
`BackendNodeId` (plus `DownloadId` and `NodeId`), so one kind of id cannot be passed where another goes. Each
serializes as the bare string (or number) and converts from one:
`browser.attach_page(&TargetId::from(id))` for an id read from `/json` or a
file.

Each page eoka opens gets its own window, so pages driven at the same time
all render (a background tab gets no animation frames, and actions on it
would wait out their deadline). Attached to your own browser in
`Mode::Plain`, eoka opens tabs instead.

## Many sessions: browser contexts and a warm pool

```rust
// Isolated cookies, storage and cache inside one Chrome (~0.1s to open).
let context = browser.new_context().await?;
let page = context.new_page("https://example.com").await?;
context.close().await?; // closes its pages and discards its storage

// Browsers launched ahead of time; acquire() hands one over at once.
let pool = eoka::BrowserPool::new(config, 4).await?;
let browser = pool.acquire().await?; // a replacement launches in the background
pool.close().await?;
```

A `BrowserContext` shares its browser's identity (fingerprint, user agent,
timezone, proxy and proxy credentials) and Chrome process; only stored state is
separate. Contexts live in memory like an incognito window, but in probes on
Chrome 158 pages could not tell: the storage quota, IndexedDB, service workers
and third-party cookies behave as in the default context. Five contexts used
about two thirds of the memory of five browsers. `watch_downloads` covers only the
default context.

Use `BrowserPool` when sessions need separate fingerprints or Chrome
processes. Each acquired browser belongs to the caller and is never reused.
The pool needs fresh profiles (`Profile::Ephemeral`). It saves Chrome's
startup and geo alignment's lookup on every acquire. If the pool is empty,
`acquire` launches a browser itself.

## Connect to an existing Chrome

Attach to a browser you already launched with `--remote-debugging-port` instead of
spawning one. `Browser::connect` takes a port (HTTP discovery on `127.0.0.1`)
or a browser WebSocket URL, and defaults to `BrowserConfig::plain()`
(`Mode::Plain`), so the user's tabs are left untouched (no evasion injection,
full CDP access). Its setters cover only what applies to a running Chrome:
`.stealth(Stealth, Viewport)` switches to `Mode::Stealth` with that viewport,
`.proxy_credentials(user, password)` answers proxy challenges, plus
`.cdp_timeout(..)`, `.ignore_cert_errors()` and `.debug_dir(..)`.

```rust
// Start Chrome yourself: chrome --remote-debugging-port=9222
let browser = Browser::connect(9222).await?;                // HTTP discovery
// or the ws:// URL from http://localhost:9222/json/version:
let browser = Browser::connect("ws://127.0.0.1:9222/devtools/browser/...").await?;

for tab in browser.tabs().await? {
    println!("{} — {}", tab.title, tab.url);
}
let page = browser.attach_page(&target_id).await?;
browser.disconnect().await?;                                // leaves Chrome running
```

## Browser ownership and debugging ports

Explicit debugging ports are preserved; `Mode::Plain` launches default to a
fixed nonzero port, so other tools can attach.
`close()` gives owned browsers up to five seconds to flush state before termination.
Browsers eoka attached to (`Browser::connect`) are only disconnected, whatever
their mode.

## Crashes and lost connections

A Chrome that eoka launched never outlives the process that launched it. On
Linux and macOS it also runs with `--remote-debugging-pipe` on a pipe only that
process holds, so if the process exits without closing the browser (killed,
crashed, `std::process::exit`), Chrome sees the pipe close and shuts down
cleanly, flushing a durable profile and releasing its lock. Dropping a
`Browser` kills its Chrome at once.

When Chrome exits or the `DevTools` socket drops, pending and later calls fail
promptly with `ErrorCode::Transport`, and `browser.is_connected()` turns
`false`. A connection never reopens: launch or connect a new `Browser`. A
crashed tab fails its calls with `target_crashed` and recovers on navigation;
a tab closed underneath you (by the site, the user or a crash of its window)
fails with `target_closed`; the rest of the browser keeps working.

A page whose main thread is stuck (a script that never yields, an open
`alert()`) or a frozen Chrome no longer costs the whole `cdp_timeout` per call.
After a command has waited 5s, eoka sends the page a trivial
`Runtime.evaluate`; if that also goes unanswered for 5s, the command fails with
`ErrorCode::Unresponsive`. A busy page that still answers keeps waiting up to
`cdp_timeout`, and a command that reaches `cdp_timeout` on a live connection is
`unresponsive` too, not `transport`. Other tabs keep working, and
`browser.close_tab` closes the stuck one.

A profile lock (`SingletonLock`) whose owner has exited, is a zombie, or was
recorded on another host (a container restarted under a new hostname) is
cleared before launch instead of refusing the profile.

## Driving eoka from Playwright, Puppeteer or Browser Use (experimental)

```rust
let proxy = browser.serve_cdp(eoka::cdp::CdpProxyOptions::default()).await?;
println!("{}", proxy.ws_url()); // connectOverCDP / puppeteer.connect / Browser(cdp_url=...)
```

Pages the client opens get eoka's fingerprint and evasions, and keep them after
the client disconnects. The default `RuntimeMode::Emulate` keeps
`Runtime.enable` off Chrome and synthesizes the execution-context events those
clients need; console and page-error events are not delivered. Set
`options.mode = ProxyMode::Stealth { runtime: RuntimeMode::Forward }` to get
them, at the cost of a `Runtime.enable` detectors can see, or
`ProxyMode::PassThrough` to forward all traffic unchanged. Run
`cargo run --example cdp_proxy` for a ready endpoint.

`serve_cdp` needs the `cdp-proxy` cargo feature (on by default).

## Raw CDP

eoka's own CDP schemas are private. For a command eoka does not wrap, define
it as an `eoka::cdp::Command` (parameters, method name, response type) and
send it with `page.session().execute(..)` (the page's target) or
`browser.execute(..)` (the browser target). `session().send(method, params)`
is the untyped form. Stealth browsers still refuse detectable commands such as
`Runtime.enable`.

```rust
#[derive(serde::Serialize)]
struct GetHistogram<'a> {
    name: &'a str,
}

#[derive(serde::Deserialize)]
struct Histogram {
    histogram: serde_json::Value,
}

impl eoka::cdp::Command for GetHistogram<'_> {
    const METHOD: &'static str = "Browser.getHistogram";
    type Response = Histogram;
}

let startup = browser.execute(&GetHistogram { name: "Startup.FirstWebContents.NonEmptyPaint3" }).await?;
println!("{}", startup.histogram);
```
