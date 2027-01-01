# Browsers, tabs and sessions

Part of the [eoka](../README.md) guide. Snippets assume `use eoka::*;` and an async context returning `eoka::Result`.

- [Launching and closing](#launching-and-closing)
- [Tabs](#tabs)
- [Many sessions: browser contexts and a warm pool](#many-sessions-browser-contexts-and-a-warm-pool)
- [Proxies per context, rotation and geo identity](#proxies-per-context-rotation-and-geo-identity)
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
all render (a background tab gets no animation frames). A popup or new tab
a page opens covers its opener; a click, hover or drag on the opener
switches back to it first, as a user would. Attached to your own browser in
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

By default a `BrowserContext` shares its browser's identity (fingerprint,
user agent, timezone, proxy and proxy credentials) and Chrome process; only
stored state is separate. It can have its own proxy and geo identity instead
(next section). Contexts live in memory like an incognito window, but in probes on
Chrome 158 pages could not tell: the storage quota, IndexedDB, service workers
and third-party cookies behave as in the default context. Five contexts used
about two thirds of the memory of five browsers. `browser.watch_downloads`
covers the default context and `context.watch_downloads` one context.

Several processes can share one Chrome: one launches it with a `DevTools`
port (`--remote-debugging-port=0` in `extra_args`; see
[debugging ports](#browser-ownership-and-debugging-ports)) and hands
`browser.endpoint()` (its `DevTools` WebSocket URL) to the others, and each
connects in stealth mode and works in its own context (`context.tabs()` lists
only that context's tabs). A client gives its own
contexts' popups and shared workers its identity and leaves everyone
else's to them; its contexts close when it disconnects, even if it is killed.

```rust
let browser = Browser::launch_with(|c| {
    c.launch.extra_args.push("--remote-debugging-port=0".into());
})
.await?;
let endpoint = browser.endpoint().expect("a launch with a port has one").to_owned();
// In another process:
let client = eoka::Browser::connect(endpoint.as_str())
    .stealth(eoka::Stealth::default(), eoka::Viewport::default())
    .await?;
let context = client.new_context().await?;
```

Use `BrowserPool` when sessions need separate Chrome processes. Each browser
has a fresh profile and its own canvas and audio noise, but the same user
agent, screen and GPU as the rest of the pool. Each acquired browser belongs to the caller and is never reused.
The pool needs fresh profiles (`Profile::Ephemeral`). It saves Chrome's
startup and geo alignment's lookup on every acquire. If the pool is empty,
`acquire` launches a browser itself.

## Proxies per context, rotation and geo identity

Each context can send its traffic through its own proxy, with its own
credentials, and then reports a timezone, `Intl` locale, `navigator.languages`,
`Accept-Language` and geolocation that match where that proxy exits. Bring
your own proxies; `ProxyPool` hands them out.

Chrome's WebRTC IP policy is browser-wide, and without it a page sends UDP
from the host, past the context's proxy. A launch without its own
`config.proxy` therefore opts in once, or `new_context().proxy(..)` is
refused:

```rust
let browser = eoka::Browser::launch_with(|config| {
    config.launch.extra_args.push("--webrtc-ip-handling-policy=disable_non_proxied_udp".into());
})
.await?;

// One proxy per line (any form Proxy::parse takes), optionally its country.
let pool = eoka::ProxyPool::parse(
    "http://user:pass@203.0.113.7:8080 DE
     203.0.113.8:8080:user:pass JP
     socks5://198.51.100.4:1080",
)?;

// Sticky per session key: alice keeps her IP until it is blocked.
let alice = browser.new_context().proxy(pool.sticky("alice")?).await?;
assert_eq!(alice.timezone(), Some("Europe/Berlin"));
let page = alice.new_page("https://example.com").await?;

// Rotate on block: cool the proxy down for 10 minutes, move alice to another.
if page.text().await?.contains("Access denied") {
    alice.close().await?;
    let alice = browser.new_context().proxy(pool.rotate("alice")?).await?;
    alice.new_page("https://example.com").await?;
}
```

Where the identity comes from, in order:

1. `.country("DE")` on the context, else the proxy's `country`
   (`Proxy::with_country`, or the country after a pool line): languages,
   the country's most populous timezone and a point in its largest city, from
   a built-in table of about 50 countries. No lookup.
2. Otherwise, with a proxy, one lookup of the context's exit IP through the
   proxy (ipwho.is, falling back to Cloudflare's trace for the country). A
   proxy that cannot be reached fails with `proxy_unavailable`.
   `.lookup_geo(false)` skips it and keeps the browser's identity, which then
   disagrees with the IP.
3. `.timezone(..)`, `.languages(..)` and `.geolocation(..)` override what was
   derived, and work without a proxy too.

The identity reaches everything the context runs: pages, cross-site
(out-of-process) iframes, and dedicated, shared and service workers
(`Emulation.setTimezoneOverride` and `setLocaleOverride` per target, the
evasion script's languages, the user-agent override's `Accept-Language`).
CreepJS on Chrome 158 reports 0 lies in US, DE and JP contexts of one
browser, with its worker scope agreeing. The geolocation needs the page to be
granted the permission, as on a real device. The rest of the fingerprint
(user agent, GPU, screen, hardware) stays the browser's; browsers that need
different ones need different configs (`Stealth::user_agent`).

`ProxyPool` rotates round-robin (`with_rotation(Rotation::Random)` picks at
random), skips proxies reported blocked (`report_blocked`, `rotate`) for its
cooldown (`with_cooldown`, 10 minutes), and fails with `proxy_unavailable`
when none is ready. Chrome fixes a context's proxy when it is created, so
rotating means a new context; export cookies first (`BrowserSession`) to keep
a login. Chrome cannot authenticate to SOCKS proxies, so `Proxy::parse`
refuses SOCKS URLs with credentials. Loopback hosts always skip a context's
proxy unless `.proxy_bypass("<-loopback>")` says otherwise.

## Connect to an existing Chrome

Attach to a browser you already launched with `--remote-debugging-port` instead of
spawning one. `Browser::connect` takes a port (HTTP discovery on `127.0.0.1`)
or a browser WebSocket URL, and defaults to `BrowserConfig::plain()`
(`Mode::Plain`), so the user's tabs are left untouched (no evasion injection,
full CDP access). Its setters cover only what applies to a running Chrome:
`.stealth(Stealth, Viewport)` switches to `Mode::Stealth` with that viewport,
`.proxy_credentials(user, password)` answers proxy challenges, plus
`.cdp_timeout(..)` and `.ignore_cert_errors()`. A stealth connection opens a
blank tab for a moment to read Chrome's languages; a program that connects to
the same Chrome again can pass on what `browser.native_languages()` said, with
`.native_languages(..)`, and skips that tab. Pass only what that same Chrome
reported: pages see these languages.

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

A Chrome that takes 20ms or more to answer, for example at the far end of an SSH
tunnel, gets a compressed connection, which carries text in a small part of the
bytes. Nothing needs to be set for it.

In such a Chrome (version 156 or later), WebSocket and server-sent messages stay
off the connection once they hold other answers up, so a live video or price feed
does not make every call slow. eoka then follows that page's requests through a
hidden page. It is no tab, and shows in no window, history or extension; only
other DevTools clients see it, as a target of type `other`. It closes with the
tab, with the connection, or after 5 minutes without word from eoka. A request
capture on the page still receives the messages.

## Browser ownership and debugging ports

Chrome serves `DevTools` without authentication, so any local user can drive
a browser through its debugging port. On Linux and macOS a stealth launch on
an ephemeral profile therefore opens no port: eoka talks to Chrome over its
`DevTools` pipe, which only the launching process holds. Durable profiles keep
a port (a later launch on the same profile reuses the running Chrome through
it), and `Mode::Plain` launches use a fixed nonzero port, so other tools can
attach. An explicit `--remote-debugging-port` in `extra_args` is preserved and
gives any launch a port, for example to share one Chrome between processes
or for `serve_cdp`. Windows launches always use a port.
`close()` gives owned browsers up to five seconds to flush state before termination.
Browsers eoka attached to (`Browser::connect`) are only disconnected, whatever
their mode.

## Crashes and lost connections

A Chrome that eoka launched never outlives the process that launched it. On
Linux and macOS it also runs with `--remote-debugging-pipe` on a pipe only that
process holds, so if the process exits without closing the browser (killed,
crashed, `std::process::exit`), Chrome sees the pipe close and shuts down
cleanly, flushing a durable profile and releasing its lock. Dropping a
`Browser` closes that pipe the same way and blocks until Chrome exits (killing
it after 5s); prefer `close().await` in async code. On Windows a dropped
`Browser` kills its Chrome at once.

When Chrome exits or the `DevTools` socket drops, pending and later calls fail
promptly with `ErrorCode::Transport`, and `browser.is_connected()` turns
`false`. A connection never reopens: launch or connect a new `Browser`. A
crashed tab fails its calls with `target_crashed` and recovers on navigation;
a tab closed underneath you (by the site, the user or a crash of its window)
fails with `target_closed`; the rest of the browser keeps working.

A browser you connected to can also go silent without its connection closing: a
lost route, a stopped container, a laptop that sleeps. When a command is owed a
reply and nothing arrives for 5s, eoka pings the browser. After 30s without a
single byte, calls that read the page or run script fail at once with
`ErrorCode::Unresponsive` and are not sent; input, navigation and tab commands
are still sent and wait as usual. `is_connected()` stays `true`: the pages are
kept, and everything works again when the browser answers. An idle connection is
never pinged, and a Chrome eoka launched is exempt.

After a sleep, a new network or a VPN switch the browser is often back within
reach while the old connection is dead for good. So during the silence eoka also
asks the browser's address for `/json/version`. If the same browser keeps
answering there while the connection stays silent, for at least 70s of silence
in all (longer after a longer outage, because TCP may still revive the
connection), the connection counts as closed: calls fail with
`ErrorCode::Transport` and you can connect again. eoka asks only when it was
given Chrome's own `ws://host:port/devtools/browser/<id>` address, without a
token, and never opens a second `DevTools` session.

A page whose main thread is stuck (a script that never yields, an open
`alert()`) or a frozen Chrome no longer costs the whole `cdp_timeout` per call.
After a command has waited 5s, eoka sends the page a trivial
`Runtime.evaluate`; if that also goes unanswered for 5s, the command fails with
`ErrorCode::Unresponsive`. (Actions and waits go on if the page only waits for
the server of its next document.) On a small or crowded machine a script can take that
long only because it gets little processor time. The command then waits on until
the script ends or has had 4s of processor time since the 5s mark, at most
`cdp_timeout`. A busy page that still answers keeps waiting up to
`cdp_timeout`, and a command that reaches `cdp_timeout` on a live connection is
`unresponsive` too, not `transport`. Other tabs keep working, and
`browser.close_tab` closes the stuck one.

A profile lock (`SingletonLock`) whose owner has exited, is a zombie, or was
recorded on another host (a container restarted under a new hostname) is
cleared before launch instead of refusing the profile.

## Driving eoka from Playwright, Puppeteer or Browser Use (experimental)

The proxy reaches Chrome through its `DevTools` port, so launch with one:

```rust
let browser = Browser::launch_with(|c| {
    c.launch.extra_args.push("--remote-debugging-port=0".into());
})
.await?;
let proxy = browser.serve_cdp(eoka::cdp::CdpProxyOptions::default()).await?;
println!("{}", proxy.ws_url()); // connectOverCDP / puppeteer.connect / Browser(cdp_url=...)
```

Pages the client opens get eoka's fingerprint, evasions and viewport, and keep
them after the client disconnects. A viewport the client sets (Playwright's
`set_viewport_size`) replaces eoka's on that page, and clearing it restores
eoka's; a timezone it sets does the same. The default `RuntimeMode::Emulate` keeps
`Runtime.enable` off Chrome and synthesizes the execution-context events those
clients need; console and page-error events are not delivered, and a function
the client exposes reaches a new document a moment after its first scripts ran.
Set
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
