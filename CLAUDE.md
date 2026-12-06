# CLAUDE.md

Guidance for Claude Code when working with this repository.

## Build & Test

Minimum supported Rust version: 1.85. CI checks the library on Rust 1.85.0.
The committed `Cargo.lock` records the dependency graph used by CI and MSRV checks.

```bash
cargo build                          # Build library
cargo build --examples               # Build examples
cargo run --example basic            # Basic usage
cargo run --example detection_test   # Bot detection tests (sannysoft, browserleaks, etc.)
cargo run --example rebrowser_test   # Rebrowser bot detector test
cargo run --example detection_test -- --visible  # Visible browser
cargo run --example request_capture  # HTTP request capture demo
```

### Tests & lint

Unit/regression tests are pure logic — no browser required.

```bash
cargo test --lib                     # all unit + regression tests
cargo t                              # alias for the above
cargo test --lib session::           # one module
cargo test --lib test_cookie_header  # one test (substring match)
cargo test --lib -- --nocapture      # show test output

cargo fmt                            # format
cargo fmt --all --check              # verify formatting (CI)
cargo clippy --all-features --all-targets -- -D warnings   # lint (CI-equivalent)
cargo lint                           # alias for the above
```

Extra Clippy lints live in `[lints.clippy]` in `Cargo.toml`. Fix a hit, or
use a scoped `#[allow(..., reason = "...")]` when the value is provably
bounded or the item is public API.

Pre-push gates (mirrors CI in `.github/workflows/ci.yml`; browser checks need
Chrome and Xvfb):

```bash
cargo fmt --all --check
cargo clippy --all-features --all-targets --locked -- -D warnings
cargo test --all-features --locked
cargo build --examples --locked
cargo +1.85.0 check --lib --all-features --locked
cargo semver-checks check-release --all-features   # needs cargo-semver-checks
xvfb-run -a cargo test --all-features --locked --no-fail-fast --tests -- --ignored --test-threads=1
```

CI's Semver job runs `cargo semver-checks` against the newest eoka on
crates.io: a breaking public API change needs a minor bump (0.x) in
`Cargo.toml` in the same PR, and the `downstream-breaking` label does not
waive it.

Pull requests run only the fast checks (fmt, clippy, Linux unit tests, semver,
examples, MSRV, cargo-deny); the merge queue and pushes to main also run the
browser suites, downstream eoka-tools and macOS/Windows unit tests. A
`downstream-breaking` label on the PR lets the queue merge with downstream red.
CI pins Chrome for Testing in `.github/chrome-version` (156.0.8078.80), runs
every ignored browser test with nextest in four shards (`.config/nextest.toml`
retries a failure once and reports it as FLAKY) and uploads a JUnit report. CI
also runs on pushes to main, and Publish runs only after CI passes on the commit
it publishes. Cookie and lifecycle regressions use local HTTP fixtures. Chrome
wrapper scripts are resolved to their underlying ELF executable; do not skip
that regression.

All browser tests are modules of one binary, `tests/integration.rs`
(`tests/integration/*.rs`); add new ones there, not as new top-level files.
Run one file with `cargo test --test integration -- --ignored page_coverage::`.
Set `EOKA_TEST_CHROME_PATH` to the pinned Chrome (under
`~/.cache/eoka/chrome-linux-x64-gnu-156.*`); a local beta Chrome may lack WebGL
under Xvfb. Run one Chrome suite at a time.

## Architecture

```
src/
├── lib.rs              # Module list and the public `pub use` block
├── config.rs           # StealthConfig, Mode, Proxy
├── browser.rs          # Browser API, tabs and session setup
├── browser/launch.rs   # Chrome launch preparation and profile ownership; launch/args.rs builds flags
├── browser/discovery.rs # Chrome discovery, wrapper-to-ELF resolution, executable identity and the cache directory
├── page.rs             # Page abstraction
├── page/evaluate.rs    # Eval builder behind Page::eval/eval_fn (frames, no_await, json, discard)
├── page/frames.rs      # Frame snapshots, geometry and frame evaluation
├── page/frames/shadow.rs # Clicking inside (closed) shadow roots
├── page/text_candidates.js # The one text matcher (find_by_text, text locators)
├── element.rs          # Element handles, pinned to backend node ids
├── network.rs          # Captured request types; network/{capture,store}.rs (RequestCapture)
├── session.rs          # Cookie import/export (incl. CHIPS partition keys); session/matching.rs scopes cookies
├── error.rs            # Error struct + Detail; error/code.rs (ErrorCode), error/classify.rs (CDP error text)
├── util.rs             # lock_unpoisoned, spawn_detached (Drop cleanup), deadline_after, Redacted, without_query, write_private
├── action/             # Action engine: runner, perform, locator, destination
├── cdp/
│   ├── transport.rs    # WebSocket commands, cancellation and routes
│   ├── transport/      # Connect, pending commands, reader, writer task, Fetch interception, shutdown, Chrome process lifecycle
│   ├── connection.rs   # Connection and shared target/session state
│   ├── connection/     # Session commands grouped by page/network/document/input
│   ├── proxy.rs        # Browser::serve_cdp loopback endpoint; proxy/runtime.rs emulates Runtime.enable
│   ├── headers.rs      # Target-scoped temporary header cleanup and recovery
│   ├── network_idle.rs # Private CDP request tracking, independent of capture
│   ├── discover.rs     # DevTools HTTP discovery (/json/version, /json)
│   ├── profile.rs      # A running Chrome's SingletonLock, DevToolsActivePort and argv
│   ├── types.rs        # Protocol type re-exports
│   └── types/          # Hand-written CDP schemas grouped by domain
└── stealth/
    ├── evasions.rs     # Script selection and fingerprint substitution
    ├── evasions/scripts/ # JavaScript assets, embedded at compile time
    ├── patcher.rs      # Opt-in binary patching; patcher/{sections,cache,macos}.rs
    ├── human.rs        # Human facade (moves, clicks, typing, drags); human/profile.rs is the one timing profile
    ├── fingerprint.rs  # Fingerprint generation and persistence
    └── fingerprint/catalog.rs # Platform defaults and lookup tables
```

## Action contract

`Page::explore(Action, ActionOptions)` is the opt-in agent exploration entry point.
It preserves actionability, one deadline, durable dispatch hooks and
cleanup. Without intrinsic or explicit completion evidence, `Ok(receipt)` has
`OutcomeUnknown`; inspect the receipt. `Page::act` remains strict.

Text fill/type use `InputMode::Sequential` by default and check the original
input before each character; `InputMode::Bulk` opts into one native insertion
and `InputMode::Human` sends trusted
keydown/keyup pairs at irregular intervals. Human input has one profile
(`src/stealth/human/profile.rs`, `HumanSpeed`): `page.human()`,
`Action { human: true }` (at `Normal`), `InputMode::Human` and shadow clicks
take their paths, click timing and key rhythm from it, and every input event
is built by `page/input/coordinated.rs`. Human typing averages ~240ms a
character inside the action's one deadline (30s default), so a human fill past
~100 characters times out partway with `OutcomeUnknown` and a partial value;
callers must raise `timeout_ms` for long text. Key timing (Dhakal et al. 2018), Fitts's
law at 220ms/bit, 125 Hz pacing and Chromium's wheel notches are published or
sourced; click timing, overshoot and the speed factors are choices (the
CHANGELOG lists which). Human clicks aim inside the target, typed
capitals press a real Shift, and no move repeats the pointer's position. Fill fails with `ValueMismatch`
(character counts only) once a different value has been stable for 750ms.
Locators, finders (`find`, `find_all`, `find_by_text`), waits and `Element`
reads all resolve in one cached isolated world per frame
(`src/action/locator.rs`), never in the page's main world; pinned `Element`
nodes too, each in the world of its own same-process frame when no `frame_id` is given. `find` and `find_by_text` take the first match and are never
ambiguous. Waits and `wait_for_expectation` share one poll loop
(`src/page/wait.rs`: 10/20/50ms backoff, one deadline, a navigation race or
lost context is "not yet").
`Expectation::DocumentReady`, `Enabled` and `All` express readiness within one
deadline. `Destination` controls current/new-tab verification, with correlated
child targets recorded in `ActionReceipt::destination_target_id`.
`Locator::state` returns a `ControlState` without input values.
JavaScript runs through `Page::eval`/`eval_fn`, which return an `Eval` builder
whose doc (`src/page/evaluate.rs`) is the one statement of the frame, json,
no_await and discard rules.

`Locator` offers click, double_click, hover, fill, type_text, focus, submit, select, upload and scroll_into_view. `Page::act(Action, ActionOptions)` and
`Page::locator`/`locator_text` provide receipts, strict execution-time resolution,
actionability checks, one deadline, per-target serialization and bounded held-input
cleanup. Through `act` and `Locator`, click/type/key/submit/drag require an explicit
expectation. Page and Element shorthand for those actions returns `ActionCall`
(`src/action/call.rs`), which runs through `explore`: a plain `.await` proves dispatch
only (`OutcomeUnknown`), `.expecting(..)` proves one call and `.timeout(Duration)`
sets its deadline (1ms..=24h; sub-millisecond rounds up). Human clicks/hovers use
`Action::{Click,Hover} { human: true }`. `type_text` requires an editable focus. Page handles carry
`ActionDefaults` (`with_action_defaults`; `action_options()` returns them as
`ActionOptions`) and never an expectation. Element handles
stay pinned and never retarget replacements. Fill/select/upload/focus/hover/scroll
and navigation verify intrinsic results; an aborted navigation fails at once with
`navigation_aborted`, and post-dispatch checks treat a destroyed context as
"not yet". `with_retry` retries only `Error::is_retryable` errors, so it never
replays input that may have landed. An action error (`Detail::Action`, with
`Error::receipt()` and `Error::cause()`) distinguishes not dispatched, uncertain, and verified outcomes. Low-level input, JavaScript and CDP remain primitives.
`src/action/` owns this engine; persistence and file policy remain in eoka-tools.

Pointer preparation scrolls clipped targets through scroll containers. Fill
supports native date/time/month/week values with browser normalization; invalid
native values and unsupported input actions fail before dispatch.
`Element::is_visible`, visibility waits and `Expectation::Visible` read the same
`properties.js` rule in the same world and do not imply enabled state or hit testing. Browser regressions for these cases
live in `tests/integration/page_coverage.rs`.

## Public API Overview

### Browser
- `Browser::launch()` / `Browser::launch_with_config(config)`
- `Browser::launch_with(|config| { ... })` - Inline tweaks to default stealth config
- `browser.new_page(url)` - Create page and navigate
- `browser.tabs()` - List all open tabs (returns `Vec<TabInfo>`)
- `browser.activate_tab(id)` - Focus a tab
- `browser.close_tab(id)` - Close a specific tab
- `browser.close()`
- `browser.serve_cdp(CdpProxyOptions)` - Experimental loopback CDP endpoint for Playwright/Puppeteer/Browser Use; client pages get eoka's identity (`RuntimeMode::Emulate` keeps `Runtime.enable` off Chrome)

### Page - Finding Elements
- `page.find(selector)` / `page.find_all(selector)` - By CSS selector (first match / all, document order)
- `page.find_by_text(text)` - By visible text, case-insensitive contains (interactive first, then the innermost static match)
- `page.exists(selector)` - Check existence
- No text form of `find_all`: `page.locator_text(text).nth(i)` reaches the i-th match, but only interactive matches when any exist (static ones are then unreachable); `Locator` has no count (`nth(i).state()` is `None` past the end). Exact text needs `LocatorQuery::Text { exact: true }` built directly; starts-with/ends-with matching is gone

### Page - Navigation
- `page.goto(url)` - Navigate to URL
- `page.goto_with_referrer(url, referrer)` - Navigate with custom Referer
- `page.goto_with_headers(url, headers)` - Target-serialized temporary headers; clears to empty after success/error/cancellation. Cleanup survives cancellation for up to five seconds. Later commands wait and retain failures until successful `clear_extra_headers()` recovery on the original session. Raw transport calls bypass this coordination.
- `page.reload()` - Reload the page
- `page.back()` / `page.forward()` - History navigation; no entry fails before dispatch with `history_unavailable`

### Page - Clicking
- `page.click(selector)` - Returns `ActionCall`: `.await` proves dispatch only, `.expecting(..)` proves the result
- `page.click_at(x, y)` - Click at coordinates
- Human or by-text clicks, fills and hovers: `page.act(Action::Click { human: true, .. })`, `page.locator_text(text)`, `InputMode::Human`
- `page.click_shadow(selector)` / `page.click_shadow_in_frame(frame_id, selector)` - Click through closed shadow roots (top frame or any child frame); maps frame-local coordinates and uses human-like movement

### Page - Form Filling
- `page.fill(selector, value)` - Clear and type
- `page.type_text(text)` - Type into focused element (`ActionCall`)
- `page.type_into(selector, text)` - Type without clearing (`ActionCall`)

### Page - Waiting
- `page.wait_for(selector, timeout)` - Wait for element in DOM; every wait/retry timing is a `std::time::Duration`
- `page.wait_for_visible(selector, timeout)` - Wait for a rendered element with visible CSS and a nonzero box
- `page.wait_for_hidden(selector, timeout)` - Wait for element to disappear
- `page.wait_for_text(text, timeout)` - Wait for text to appear
- `page.wait_for_url_contains(pattern, timeout)` - Wait for URL pattern
- `page.wait_for_network_idle(idle, timeout)` - Private CDP tracking of the loaded top document's fetch/XHR requests through body completion, including preexisting requests. Excludes workers/subframes/WebSockets. Previously untracked attached tabs need full navigation/reload; same-document navigation is insufficient. Tracking failures/disconnection return errors; the entire wait obeys the timeout.
- `page.wait(duration)` - Fixed delay

### Page - Info & Debug
- `page.url()` / `page.title()` / `page.content()` / `page.text()`
- `page.target_id()` - Get tab identifier (for multi-tab)
- `page.screenshot()` / `page.screenshot_jpeg(quality)`
- `page.screenshot_with_options(&ScreenshotOptions)` - Typed PNG/JPEG/WebP, document-relative CSS crop or full page; PNG rejects quality, JPEG/WebP accept 0–100. Crop and full page conflict; viewport DPR is the single render scale.
- `page.start_recording(NativeRecordingOptions)` - Native Chrome MP4 handle; stop, read chunks up to 64 KiB through EOF, close; explicit cancel and bounded best-effort Drop cleanup. Active/ready page and one recorder per target; unsupported fails without fallback.
- `page.set_viewport(width, height, device_scale_factor)` - CSS viewport dimensions and finite positive DPR; `640, 360, 2.0` captures 1280×720 physical pixels. Non-live sessions apply configured viewport/DPR at setup; live attachment preserves existing metrics.
- `page.reset_viewport()` - Clear emulation and restore native window content dimensions/DPR, not the launch override. Overrides and resets affect all handles to the same tab and persist across navigation.
- `page.debug_state()` - Returns `PageState` with element counts
- `page.debug_screenshot(prefix)` - Timestamped screenshot

### Page - JavaScript & Frames
- `page.eval::<T>(js)` / `page.eval_fn::<T>(f, &args)` - Run JavaScript; returns an `Eval` builder, awaited
- `.no_await()` - Don't await promises; `.discard()` - discard the result (`Eval<()>`); `.json(max_bytes)` - strict JSON with an in-browser byte limit
- `.frame(Frame::Selector(css))` / `.frame(Frame::Id(id))` - JS in an iframe (runs in an isolated world, CSP-safe)
- `page.frames()` - List all frames

### Page - File Uploads
- `page.upload_file(selector, path)` - Upload single file
- `page.upload_files(selector, &[paths])` - Upload multiple files

### Page - Select/Dropdowns
- `page.select(selector, value)` - Select by value
- `page.select_by_text(selector, text)` - Select by visible text
- `page.select_multiple(selector, &[values])` - Multi-select

### Page - Hover
- `page.hover(selector)` - Move mouse to element (reveal menus)

### Page - Keyboard
- `page.press_key(key)` - Press key with modifiers (`Enter`, `Ctrl+A`, `Cmd+C`); returns `ActionCall`
- `page.select_all()` / `page.copy()` / `page.paste()` - Platform-aware clipboard (`ActionCall`)

### Page - Network & Cookies
- `page.fetch_bounded(&BoundedFetchRequest)` - Credentialed streaming text inspection, default 8192 raw bytes, maximum 16 MiB; binary MIME bodies skipped, zero means headers only. Original `Page::fetch` is unchanged.
- `browser.watch_downloads(staging_directory)` - Owned-browser exclusive native GUID events, popup ancestry and cancellation. Subscribe before triggering, await `stop()` to restore download settings while keeping shared target discovery active; failed restoration blocks reuse. File/job policy belongs to eoka-tools. `page.navigate_for_download(url, referrer)` tolerates attachment navigation, but completion requires native events and file verification. Regression: `cargo test --lib download::`.
- `page.capture_state()` / `page.restore_state(state)` - Like `storageState`: all sites' cookies in the page's browser context, current origin's storage; restore replaces the jar except on live sessions, which merge
- `page.cookies()` (current URL) / `page.all_cookies()` (all sites in the page's browser context) / `page.set_cookie(name, value, domain, path)` / `page.delete_cookie(name, domain)`
- `BrowserSession::cookies_for_url(url)` / `cookie_header_for(url)` - RFC 6265 scoped, exact values, `invalid_url` on ambiguous URLs; `save` writes `0600` atomically
- `page.clear_all_cookies()` / `page.set_cookies_bulk(cookies)` - Bulk operations
- `page.set_extra_headers(headers)` / `page.clear_extra_headers()` - Custom HTTP headers
- `page.capture_requests(RequestCaptureOptions)` - Page-scoped bounded `RequestCapture`: `requests`, `get`, `drain_completed`, `wait_for`, `stats`, `response_body`, `stop`. Never sends `Network.disable` (that drops extra headers)
- `page.get_response_body(request_id)` - Get captured response body

### Page - Configuration
- `page.set_bypass_csp(enabled)` - Disable CSP enforcement
- `page.set_javascript_enabled(enabled)` - Enable/disable JS execution (must be called before navigation)
- `page.set_user_agent(ua)` - Override User-Agent
- `page.ignore_cert_errors(ignore)` - Skip TLS verification

### Page - Dialogs
- `page.accept_dialog(prompt_text)` - Accept alert/confirm/prompt
- `page.dismiss_dialog()` - Dismiss dialog

### Page - Utilities
- `page.with_retry(attempts, delay, operation)` - Retry flaky operations

### Element
- `elem.click()` / `elem.human_click()` - Click (`ActionCall`)
- `elem.center()` - Get center coordinates
- `elem.type_text(text)` (`ActionCall`) / `elem.focus()` - Input
- `elem.is_visible()` - Check if rendered (returns `Result<bool>`)
- `elem.bounding_box()` - Get position/size (handles rotated elements)
- `elem.get_attribute(name)` - Get attribute (reads run in eoka's isolated world)
- `elem.tag_name()` / `elem.value()` / `elem.text()` / `elem.outer_html()`
- `elem.is_enabled()` / `elem.is_checked()` - State
- `elem.css(property)` - Computed style
- `elem.scroll_into_view()` - Scroll into viewport

## Key Design Decisions

### CDP Command Filtering
Transport refuses detectable commands in `src/cdp/transport.rs` (`is_blocked`):
`Runtime.enable/disable` (prevents consoleAPICalled detection),
`Debugger.enable/disable`, `HeapProfiler.enable/disable`,
`Profiler.enable/disable`, `Console.enable/disable`. A blocked command returns
a `cdp_error` naming `filter_cdp`. Only `StealthConfig.mode = Mode::Stealth` filters;
`Mode::Plain` (`live()`, and any Chrome eoka did not spawn) does not.

### Transport
A single writer task (`transport/writer.rs`) owns the socket, with a priority
lane for pongs and automatic Fetch replies, so the reader never waits on a
write. Events are broadcast as `Arc<CdpMessage>` (`EVENT_CHANNEL_CAPACITY`
4096); a subscriber that lags must recover (rescan targets, re-read the frame
tree) rather than fail an action that was already dispatched. Pending commands
record their session and fail with Chrome's `-32001` on detach. On
`Inspector.targetCrashed` they fail with `target_crashed`, and the session
refuses the commands the dead renderer would answer until
`Inspector.targetReloadedAfterCrash` (`pending::survives_crash` lists the
browser-side ones, probed on Chrome 156; navigation recovers the page). Header
cleanup on a crashed page loads `about:blank` first (Chrome keeps the
headers for the next renderer). The reader also counts main-frame
`Page.frameNavigated` (and crash recoveries) per session
(`Transport::document_epoch`); an `Element` records the count when found and
is `target_stale` once it changes, since a new renderer reuses node ids.
`tests/integration/failure_injection.rs` covers these paths. `Connection`
drops target state on `Target.targetDestroyed`, or on detach once
`Target.getTargetInfo` reports the target gone. Command ids use
1..=999,999,999 and automatic replies 1e9..=i32::MAX, both wrapping.

### X-Client-Data Header
Chrome sends `X-Client-Data` (variation IDs) to Google-owned domains, and eoka
leaves it alone: a real install sends it too. Launches pass
`--disable-field-trial-config` so Chromium's test-only variation set is never
used. It cannot be stripped through Fetch (Chrome adds it after
`Fetch.requestPaused`; verified with `--force-variation-ids`); Fetch is
enabled only for proxy credentials. DevTools silently drops commands with
ids above int32.

### Proxy Authentication
`config.proxy` is a `Proxy` (server, optional username/password; `Debug`
redacts credentials). Its credentials answer only explicit `Proxy` challenges, on both
launched and connected browsers.
`Server`, missing, and unknown sources receive `CancelAuth` without credentials.
Without configured proxy credentials, auth events remain available to the caller.
With `config.proxy` set, Chrome runs with
`--webrtc-ip-handling-policy=disable_non_proxied_udp`.

### Binary Patching
Opt-in (`patch_binary`, default false). Stock Chrome has no automation
markers. When enabled, only ChromeDriver's `$cdc_`/`$wdc_`/`$chromeDriver`
inside non-executable sections are rewritten (ELF, Mach-O, PE headers are
parsed; unparseable binaries are refused). Linux cache:
`~/.cache/eoka/patched-chrome`, verified by manifest and content hash.

### Evasion Shape
Evasions patch interface prototypes through the prelude helpers
`_eoka_patchMethod`/`_eoka_patchGetter` (native name, length, `toString`,
non-constructible, receiver checks) and only where Chrome reports something
wrong; `window.chrome`, plugins, permissions, `webdriver` and connection are
native in supported Chrome (current stable and the two majors before it), so
no repair script ships for them. An evasion stays only if a probe shows it
changes something on a supported Chrome. Timezone comes only from
`Emulation.setTimezoneOverride`. Never define properties on instances.
Each page auto-attaches its out-of-process iframes and dedicated workers
(`Session::set_up_children`): iframes get the page's overrides and evasion
script (`runImmediately`, after `Page.enable`), workers the CPU override and
`build_worker_evasion_script`. A lagging listener toggles auto-attach to
release paused children.

### Launch Flags
`CDPScreenshotNewSurface` is enabled (faster capture, no page-visible resize).
eoka-owned profiles add `--no-startup-window` (no initial tab; Chrome answers
DevTools ~30ms sooner); durable and live profiles keep the window. Chrome's
sandbox costs ~20ms of startup and stays on by default.
`chrome --version` runs once per executable; `browser/launch/version_cache.rs`
keys it by path, size and mtime (memory plus `~/.cache/eoka/chrome-version`).
A fresh profile's first navigation waits on Chrome creating its databases,
which is slow when `TMPDIR` (or `runtime_dir`) is on a disk with costly fsync.
Background tabs run at full speed (`--disable-background-timer-throttling`,
`--disable-renderer-backgrounding`, `--disable-backgrounding-occluded-windows`):
stock throttling fires a hidden tab's timers ~1/s, which stalls tabs driven side
by side. A page could notice unthrottled timers in a hidden tab.
`--disable-dev-shm-usage` is added only when `/dev/shm` is under 512 MiB
(containers); `--use-mock-keychain` only on macOS. A flag stays only if its
switch exists in Chrome or a check shows its effect where it acts.
No `--disable-ipc-flooding-protection` or `--disable-popup-blocking`: detectors flag
both, so script-opened popups need a user gesture (tests click). User `--disable-features`, `--enable-features`, `--disable-blink-features`,
`--enable-blink-features` and `--blink-settings` in `extra_args` are merged
into eoka's (Chrome keeps only the last copy of a switch).

### Fingerprint Persistence
A durable profile stores its identity in `.eoka-fingerprint.json` (0600). Only
an explicitly configured user agent must match it; the detected Chrome version
updates it. macOS identities claim Apple-silicon renderers and `arm`.

### Text Finding Priority
`src/page/text_candidates.js` is shared by `find_by_text`, `wait_for_text`
and text locators, in the isolated world:
1. Interactive elements: `a, button, input[type="submit"], input[type="button"], [role="button"], [onclick]`
2. Otherwise the innermost static match among `div, span, p, label, h1-h6, li, td, th`
Arguments reach page scripts as JSON, never spliced into source.

### Error Handling
Chrome reports lifecycle conditions only as message text. The shared
classification (session gone, context lost, node gone, not rendered) lives in
`src/error/classify.rs`: `CdpFailure` plus the narrower checks frame discovery,
shadow clicks, navigation races and recording start need. Add Chrome text
there, never at a call site; eoka's own conditions match on `ErrorCode`.
CDP "box model" errors count as an unavailable element.
Classification gates on `Error::cdp_context()`, never on message text alone.

## Error Types

One struct: `Error { code: ErrorCode, message, detail: Detail, source }`.
`code()` always returns an `ErrorCode`; `message()` is the raw text (Chrome's
message, the transport context, an element error's full text; an action or
retry returns its cause's). Accessors: `detail()`,
`receipt()`/`cause()` (action and retry), `cdp_context() -> Option<(method, code)>`
and `std::error::Error::source` (inner error, else io/serde).

```rust
Detail::None                                  // coded, transport, io, serialization, invalid_url, chrome_not_found
Detail::Cdp { method, code }                  // cdp_error: Chrome protocol errors, page JS exceptions, eoka invariants
Detail::Action { receipt, cause }             // action failures; code is the action code
Detail::Element { selector }                  // element_not_found / element_not_visible
Detail::ValueMismatch { selector, expected_chars, actual_chars } // never the values
Detail::TooLarge { maximum_bytes }            // result_too_large
Detail::RetryExhausted { attempts, last }     // retry_exhausted
Detail::Patching { operation }                // patching
```

Raise new eoka-side failures with `Error::coded(ErrorCode::X, msg)` (or
`Error::timeout`/`Error::launch`), never with a code prefix inside
`Error::cdp_msg`. Other constructors: `cdp`, `cdp_msg`, `transport`,
`transport_io`, `element_not_found`, `element_not_visible`, `invalid_url`,
`value_mismatch`, `too_large`, `retry_exhausted`, `action`, `chrome_not_found`,
`patching`. `Display` keeps each former variant's text byte for byte
(`src/error/tests.rs` pins it). `ErrorCode` compares equal to its snake_case
string and implements `FromStr`/`Deserialize`. Element not-found/not-visible
carry their codes outside actions too; inside an action they map to
`target_unavailable`, and `cdp_error`/`transport`/`io`/`serialization`/`patching`/`retry_exhausted`
to `action_failed`. `Error::is_retryable` follows `ErrorCode::is_transient`
(an action only when `NotSent`) and drives `with_retry`.

## Evasion Scripts

JavaScript lives in `src/stealth/evasions/scripts/`; public constants and script
assembly remain in `src/stealth/evasions.rs`. `include_str!` embeds these assets
at compile time, so no runtime file reads are needed.

| Script | Purpose |
|--------|---------|
| `NATIVE_TOSTRING_EVASION` | Prelude: patch helpers and native `toString` |
| `NAVIGATOR_PROPS_EVASION` | languages (one cached frozen array), platform, hardware |
| `BATTERY_EVASION` | navigator.getBattery() |
| `WEBGL_EVASION` / `CANVAS_EVASION` / `AUDIO_EVASION` | Gated together by `fingerprint_spoofing`; WebGL and canvas (HTML and `OffscreenCanvas`) also run in workers |
| `SPEECH_EVASION` | speechSynthesis.getVoices() |
| `MEDIA_DEVICES_EVASION` | mediaDevices.enumerateDevices() |
| `BLUETOOTH_EVASION` | navigator.bluetooth API |
| `KEYBOARD_EVASION` | navigator.keyboard.getLayoutMap() |

`FINGERPRINT_EVASION` is WebGL + canvas + audio.

## Common Tasks

### Add new CDP command
1. Add types to the matching domain in `src/cdp/types/`
2. Add the `Session` method to the matching module in `src/cdp/connection/`
3. Check whether the command should be blocked in `transport.rs`; keep Fetch routing policy in `transport/interception.rs`

### Add new evasion
1. Add a JavaScript asset in `src/stealth/evasions/scripts/` and its `include_str!` constant in `src/stealth/evasions.rs`
2. Add to `build_evasion_script()` function
3. Test with `cargo run --example rebrowser_test`

### Add new Page method
1. Add method to `impl Page` in `src/page.rs` or the matching `src/page/` module
2. Pass values to page scripts as `callFunctionOn` arguments or JSON literals; no DOM mutation
3. Update README.md API reference
4. Update this file

### Test detection bypass
```bash
cargo run --example detection_test    # sannysoft, browserleaks, creepjs
cargo run --example rebrowser_test    # Runtime.enable leak, etc.
# Check screenshots: sannysoft.png, rebrowser.png, etc.
```

## Dependencies

Minimal by design:
- `tokio` - async runtime
- `tokio-tungstenite` / `futures-util` - WebSocket transport (no TLS)
- `libc` - Unix process handling
- `schemars` - optional JSON schemas (`schema` feature)
- `serde`/`serde_json` - serialization
- `aho-corasick` - binary patching (opt-in)
- `memmap2` - memory-mapped file I/O
- `fastrand` - human simulation randomness
- `base64` - screenshot/response encoding
- `thiserror` - error types
- `tracing` - logging

## Exported Types

Modules are private (`#![deny(unnameable_types)]` keeps every public type
nameable); the `pub use` block in `src/lib.rs` is the API, plus the flat
`eoka::cdp` escape hatch and `eoka::stealth`. Highlights:
`Browser`, `Page`, `Eval`, `Frame`, `Element`, `BoundingBox`, `Locator`, `Action`, `ActionCall`,
`ActionOptions`, `ActionReceipt`, `Expectation`, `Destination`,
`InputMode`, `Error`, `Detail`, `ErrorCode`, `Result`, `RequestCapture`,
`RequestCaptureOptions`, `BrowserSession`, `SessionCookie`,
`DownloadWatch`, `BoundedFetchRequest`, `FrameResponseCapture`, `Mode`, `Proxy`,
`NativeRecording`, `ScreenshotOptions`, `Fingerprint`, `HumanSpeed` and
`StealthConfig`; `eoka::cdp` also exports `CdpProxy`, `CdpProxyOptions` and
`RuntimeMode`.
