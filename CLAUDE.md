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
cargo run --example cart             # Add-to-cart flow against a local fixture
cargo run --release --example population -- -n 20  # Fingerprint spread over fresh sessions
cargo run --release --example bench  # Performance: startup, actions, memory, throughput (--quick, --json, --only)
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

Clippy runs `pedantic` plus restriction lints aimed at generated code
(`[lints.clippy]` in `Cargo.toml`): no `unwrap`/`expect`/`panic` outside
tests, no string slicing by byte index, no `todo!`/`dbg!`, and every silenced
lint needs a scoped `#[expect(..., reason = "...")]` (`#[allow]` is refused).
Fix a hit rather than silencing it; prefer types that make the invariant
impossible to break over an `expect` that asserts it.

Pre-push gates (mirrors CI in `.github/workflows/ci.yml`; browser checks need
Chrome and Xvfb):

```bash
cargo fmt --all --check
cargo clippy --all-features --all-targets --locked -- -D warnings
cargo test --all-features --locked
cargo build --examples --locked
cargo check --no-default-features --lib --locked
cargo clippy --no-default-features --lib --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked
cargo +1.85.0 check --lib --all-features --locked
cargo semver-checks check-release --all-features   # needs cargo-semver-checks
xvfb-run -a cargo test --all-features --locked --no-fail-fast --tests -- --ignored --test-threads=1
```

### Features and the public API snapshot

`patcher` (stealth/patcher*, `aho-corasick`, `memmap2`), `cdp-proxy`
(cdp/proxy*, `Browser::serve_cdp`) and `recording` (src/recording/,
`NativeRecording`, `Page::start_recording`) are default features. Gate new
code of those subsystems with `#[cfg(feature = "...")]`; without `recording`,
`src/recording/disabled.rs` stands in for the per-target slot so
`cdp/connection.rs` needs no cfg. `LaunchOptions::patch_binary` stays without
`patcher` and fails the launch. CI builds and lints `--no-default-features`.

`public-api.txt` is the whole public surface (CI job "Public API snapshot").
After a public API change, regenerate and commit it:

```bash
rustup toolchain install nightly-2026-12-07 --profile minimal
cargo install cargo-public-api --version 0.53.0 --locked
cargo +nightly-2026-12-07 public-api --all-features -s \
  --omit blanket-impls,auto-trait-impls,auto-derived-impls > public-api.txt
```

Growing public structs and enums are `#[non_exhaustive]`; give a struct users
build a constructor or `Default` (fields stay public for assignment).

CI's Semver job runs `cargo semver-checks` against the newest eoka on
crates.io: a breaking public API change needs a minor bump (0.x) in
`Cargo.toml` in the same PR unless main already carries the unreleased next
minor, and the `downstream-breaking` label does not waive it.

Releases follow `RELEASING.md`: changes land under `## [Unreleased]` in
`CHANGELOG.md` and merging publishes nothing; Publish ships only a version
with a dated heading, which the weekly Release train PR adds. Keep the
eoka-tools port of unreleased breaking changes on eoka-tools' `eoka-next`
branch (merge, don't rebase; the downstream job builds it when present).

Pull requests run only the fast checks (fmt, clippy, Linux unit tests, semver,
public-API snapshot, examples, no-default-features, rustdoc, MSRV, cargo-deny); the merge queue and pushes to main also run the
browser suites, downstream eoka-tools and macOS/Windows unit tests. A
`downstream-breaking` label on the PR lets the queue merge with downstream red.
CI pins Chrome for Testing in `.github/chrome-version` (156.0.8078.80), runs
every ignored browser test with nextest in four shards (`.config/nextest.toml`
retries a failure once and reports it as FLAKY) and uploads a JUnit report. CI
also runs on pushes to main, and Publish runs only after CI passes on the commit
it publishes, and only for a dated CHANGELOG heading. Cookie and lifecycle regressions use local HTTP fixtures. Chrome
wrapper scripts are resolved to their underlying ELF executable; do not skip
that regression.

All browser tests are modules of one binary, `tests/integration.rs`
(`tests/integration/*.rs`); add new ones there, not as new top-level files.
Run one file with `cargo test --test integration -- --ignored page_coverage::`.
Set `EOKA_TEST_CHROME_PATH` to the pinned Chrome (under
`~/.cache/eoka/chrome-linux-x64-gnu-156.*`); a local beta Chrome may lack WebGL
under Xvfb. Run one Chrome suite at a time. As root (cloud agent containers)
set `EOKA_NO_SANDBOX=1`: Chrome refuses its sandbox there, and the variable
makes `LaunchOptions::default()` unsandboxed.

## Architecture

```
src/
├── lib.rs              # Module list and the public `pub use` block
├── config.rs           # BrowserConfig, Mode/Stealth, LaunchOptions, Profile, Viewport, Proxy, Endpoint
├── browser.rs          # Browser API, tabs and session setup; browser/start.rs: Launch/Connect builders
├── browser/launch.rs   # Chrome launch preparation and profile ownership; launch/args.rs builds flags
├── browser/discovery.rs # Chrome discovery, wrapper-to-ELF resolution, executable identity and the cache directory
├── browser/context.rs  # BrowserContext + NewContext builder: isolated storage, optional own proxy and geo identity
├── browser/geo.rs      # IP geo lookup (ipwho.is, Cloudflare trace), country table, Geolocation
├── browser/pool.rs     # BrowserPool: browsers launched ahead of time, refilled in the background
├── proxy_pool.rs       # ProxyPool: BYO proxies, round-robin/random, sticky keys, rotate-on-block cooldown
├── page.rs             # Page abstraction
├── page/evaluate.rs    # Eval builder behind Page::eval/eval_fn (frames, no_await, json, discard)
├── page/frames.rs      # Frame snapshots, geometry and frame evaluation
├── page/text_candidates.js # The one text matcher (text locators)
├── element.rs          # Element handles, pinned to backend node ids
├── network.rs          # Captured request types; network/{capture,store}.rs (RequestCapture)
├── recording.rs        # Native MP4 recording (feature `recording`); recording/disabled.rs stands in without it
├── session.rs          # Cookie import/export (incl. CHIPS partition keys); session/matching.rs scopes cookies
├── error.rs            # Error struct + Detail; error/code.rs (ErrorCode), error/classify.rs (CDP error text)
├── ids.rs              # TargetId, FrameId, SessionId, RequestId, BrowserContextId, BackendNodeId (transparent newtypes)
├── util.rs             # lock_unpoisoned, spawn_detached (Drop cleanup), deadline_after, Redacted, without_query, write_private
├── action/             # Action engine: runner, perform, locator, destination
├── cdp/
│   ├── transport.rs    # WebSocket commands, cancellation and routes
│   ├── transport/      # Connect, pending commands, reader, writer task, Fetch interception, shutdown, Chrome process lifecycle
│   ├── command.rs      # Public typed escape hatch: `Command` + `Session::execute`/`Transport::execute`
│   ├── connection.rs   # Connection and shared target/session state
│   ├── connection/     # Session commands grouped by page/network/document/input
│   ├── proxy.rs        # Browser::serve_cdp loopback endpoint (feature `cdp-proxy`); proxy/runtime.rs emulates Runtime.enable
│   ├── headers.rs      # Target-scoped temporary header cleanup and recovery
│   ├── network_idle.rs # Private CDP request tracking, independent of capture
│   ├── discover.rs     # DevTools HTTP discovery (/json/version, /json)
│   ├── profile.rs      # A running Chrome's SingletonLock, DevToolsActivePort and argv
│   ├── types.rs        # Protocol type re-exports
│   └── types/          # Hand-written CDP schemas grouped by domain
└── stealth/
    ├── evasions.rs     # Script selection and fingerprint substitution
    ├── evasions/scripts/ # JavaScript assets, embedded at compile time
    ├── patcher.rs      # Opt-in binary patching (feature `patcher`); patcher/{sections,cache,macos}.rs
    ├── human.rs        # Human facade (moves, clicks, typing, drags); human/profile.rs is the one timing profile
    ├── fingerprint.rs  # Fingerprint generation and persistence
    └── fingerprint/catalog.rs # Platform defaults and lookup tables
```

## Action contract

`Page::act(Action)` runs a serialized action through `ActionCall`, the one
action builder. It preserves actionability, one deadline, durable dispatch
hooks and cleanup. Without intrinsic or explicit completion evidence,
`Ok(receipt)` has `OutcomeUnknown`; inspect the receipt, or add `.strict()`.

Text fill/type use `InputMode::Sequential` by default and check (`input_target.js`, no layout reads) the original
input before each character; `InputMode::Bulk` opts into one native insertion
and `InputMode::Human` sends trusted
keydown/keyup pairs at irregular intervals. Human input has one profile
(`src/stealth/human/profile.rs`, `HumanSpeed`): `stealth::Human::new(&page)`,
`Pace::Human` (at `Normal`) and `InputMode::Human`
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
Locators, finders (`Locator::element`, `all`, `exists`), waits and `Element`
reads all resolve in one cached isolated world per frame
(`src/action/locator.rs`), never in the page's main world; pinned `Element`
nodes too, each in the world of its own same-process frame when no `frame_id` is given. `element` and `exists` take the first match (or the `nth`) and are never
ambiguous; `exists` returns `Result<bool>`. Waiting has one entry,
`Page::wait_until(Expectation)` (a `WaitUntil` builder with `.timeout`,
default the page's action deadline), network idle included
(`Expectation::NetworkIdle`, also an action expectation); there is
no sleep helper. Waits and action expectations share one poll loop
(`src/page/wait.rs`: 10/20/50ms backoff, one deadline, a navigation race or
lost context is "not yet").
`Expectation::DocumentReady`, `Enabled` and `All` express readiness within one
deadline. `Destination` controls current/new-tab verification, with correlated
child targets recorded in `ActionReceipt::destination_target_id`.
`Locator::state` returns `Result<Option<ControlState>>` (no input values).
A target that matches nothing fails after `ActionOptions::missing_target_ms`
(5s; restarts on navigation, extends while the document loads) with the
locator and similar ones (`resolve.js` `similar` pick); present but
unactionable targets wait out the deadline.
JavaScript runs through `Page::eval`/`eval_fn`, which return an `Eval` builder
whose doc (`src/page/evaluate.rs`) is the one statement of the frame, json,
no_await and discard rules.

`Page` has no element action shortcuts: element actions live on `Locator`
(and pinned `Element`), untargeted ones (history, keys, focused typing) go
through `Page::act`, and only `goto` stays on `Page`. A new `Page` method
must not duplicate a locator, `act`, an `Expectation` or a config field.
Every action method on `Locator` and `Element` (and `goto`/`act`) returns one builder,
`ActionCall` (`src/action/call.rs`): `.expect(..)` proves one call,
`.human()` sets `Pace::Human` (click/hover) or `InputMode::Human` (fill/type)
and refuses other actions, `.timeout(Duration)` sets its deadline (1ms..=24h;
sub-millisecond rounds up), `.strict()` requires an expectation for
click/type/key/submit/drag, `.referrer(..)`/`.headers(..)` edit a `goto`
(other actions refuse them when awaited), and `.options(..)` replaces all
options. Arguments that can never work (an unknown key name, a role no
element can have, a non-UTF-8 upload path) fail with `invalid_argument`
before dispatch. No method name carries a pace (`.human()` does). A plain
`.await` proves dispatch only (`OutcomeUnknown`) unless
the action verifies itself. `Page::locator` and the action methods
take `impl Into<LocatorSpec>` (a string with a one-line prefix is that
locator unless it reads as CSS, decided once in `From<&str>`; otherwise CSS.
`LocatorSpec::css` never guesses). `Page::act(Action)` is the serialized entry
(the same `ActionCall`, `.strict()` to require an expectation); it gives receipts,
strict execution-time resolution, actionability checks, one deadline,
per-target serialization and bounded held-input cleanup. `Action` has 13 kinds
(click, hover, fill, type, select, upload, press_key, submit, focus,
scroll_into_view, drag, navigate, history); `src/action/types/legacy.rs`
upgrades 0.26 JSON (back/forward/reload, select_option/select_text,
insert_text, navigate_with_headers, human/double) before deserializing.
A click without an
expectation watches up to 250ms after dispatch (`src/action/effects.rs`: CDP
navigation/window events plus an isolated-world MutationObserver and input
listeners split at the first trusted press) and names what it saw in
`ActionReceipt::effect`, keeping `OutcomeUnknown`. Typing without a target
requires an editable focus. Page handles carry
`ActionDefaults` (`with_action_defaults`; `action_options()` returns them as
`ActionOptions`) and never an expectation. Element handles
stay pinned and never retarget replacements. Fill/select/upload/focus/hover/scroll
and navigation verify intrinsic results; an aborted navigation fails at once with
`navigation_aborted`, and post-dispatch checks treat a destroyed context as
"not yet". `eoka::with_retry` (a free function) retries only `Error::is_retryable` errors, so it never
replays input that may have landed (an action only when `NotSent`; raw
`Mouse`/`Keyboard`/`Human` input errors carry `input_may_have_landed` and are
never retryable; `eval` and reads are, on transient codes). An action error (`Detail::Action`, with
`Error::receipt()` and `Error::cause()`) distinguishes not dispatched, uncertain, and verified outcomes. Low-level input, JavaScript and CDP remain primitives.
`src/action/` owns this engine; persistence and file policy remain in eoka-tools.

Pointer preparation scrolls clipped targets through scroll containers. Fill
supports native date/time/month/week values with browser normalization; invalid
native values and unsupported input actions fail before dispatch.
`Element::is_visible`, visibility waits and `Expectation::Visible` read the same
`properties.js` rule in the same world and do not imply enabled state or hit testing. Browser regressions for these cases
live in `tests/integration/page_coverage.rs`.

## Public API

The guides in `docs/` (actions, pages, network, browser, configuration) are
the reference; README is a short landing page that links them. The `pub use`
block in `src/lib.rs` is the whole surface. Document a new public method in
the matching guide. Every ```` ```rust ```` block in `docs/*.md` compiles as a
doctest: `src/guides.rs` wraps each fragment in an async fn (parameters
`page`, `browser`, `config`, `frame_id`, ... for names it uses) and writes
`tests/guide_snippets.md`, which `cargo test --doc` compiles. After editing a
guide run `EOKA_UPDATE_GUIDES=1 cargo test --lib guides` and commit the
regenerated file; `cargo test --lib` fails while it is stale. Types that derive `JsonSchema` (`Action`, `Expectation`,
`LocatorSpec`, `ActionReceipt`, ...) keep `# Examples` on their `impl` block, not
the type: the type doc becomes the schema description agents read. Examples wait on
page state (`wait_until`, expectations, network idle), never sleeps.

## Key Design Decisions

### CDP Command Filtering
Transport refuses detectable commands in `src/cdp/transport.rs` (`is_blocked`):
`Runtime.enable/disable` (prevents consoleAPICalled detection),
`Debugger.enable/disable`, `HeapProfiler.enable/disable`,
`Profiler.enable/disable`, `Console.enable/disable`. A blocked command returns
a `cdp_error` naming `filter_cdp`. Only `BrowserConfig.mode = Mode::Stealth(..)` filters;
`Mode::Plain` (`BrowserConfig::plain()`, the default of `Browser::connect`,
and any Chrome eoka did not spawn) does not. Identity settings live in
`Stealth`, the payload of `Mode::Stealth`, so a plain config cannot carry them.

### Transport
A single writer task (`transport/writer.rs`) owns the socket, with a priority
lane for pongs and automatic Fetch replies, so the reader never waits on a
write. Events are broadcast as `Arc<CdpEvent>` (`EVENT_CHANNEL_CAPACITY`
4096); a subscriber that lags must recover (rescan targets, re-read the frame
tree) rather than fail an action that was already dispatched. Pending commands
record their session and fail with Chrome's `-32001` on detach. On
`Inspector.targetCrashed` they fail with `target_crashed`, and the session
refuses the commands the dead renderer would answer until
`Inspector.targetReloadedAfterCrash` (`pending::survives_crash` lists the
browser-side ones, probed on Chrome 156; navigation recovers the page). A
renderer-side command (not in `survives_crash`) that has waited 5s sends its
session a `Runtime.evaluate("0")` probe (`Transport::wait_probed`); no answer in
5s fails it with `unresponsive`, as does reaching `cdp_timeout` on a live
socket (`transport` means the connection is gone). Chrome's `-32001` reply is
`target_closed` (`Detail::Cdp` maps it). Header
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

### Per-context Proxies and Geo Identity
`NewContext::proxy` passes `proxyServer` to `Target.createBrowserContext`.
Its credentials are registered per session (`Transport::set_session_proxy_auth`,
page sessions in `SessionSetup::apply`, iframe sessions in `set_up_child`;
forgotten on detach), so a context's challenges never get the browser's
credentials. A context with its own identity has its own `SessionSetup`
(fingerprint copy with timezone/languages, geolocation); timezone and locale
overrides are per target and Chrome never shares a renderer between
contexts, so identities cannot bleed. Shared workers take their context's
setup from `ContextChildSetups` (keyed by `browserContextId`).
`tests/integration/proxy_contexts.rs` proves page, OOPIF, dedicated, shared
and service workers, `Accept-Language`, auth and geolocation per context.

### Binary Patching
Opt-in (`LaunchOptions::patch_binary`, default false; a patched launch never
borrows a running durable-profile Chrome). Stock Chrome has no automation
markers. When enabled, only ChromeDriver's `$cdc_`/`$wdc_`/`$chromeDriver`
inside non-executable sections are rewritten (ELF, Mach-O, PE headers are
parsed; unparseable binaries are refused). Linux cache:
`~/.cache/eoka/patched-chrome`, verified by manifest and content hash.

### Evasion Shape
Evasions patch interface prototypes through the prelude helpers
`_eoka_patchMethod`/`_eoka_patchGetter`, which install proxies over the
native functions (`_eoka_proxy`: native name, length, `toString` in every
realm, non-constructible, receiver checks, cyclic prototypes refused, and `toString` on an object inheriting from one throws from a `Function.toString` frame as natively) and only where Chrome reports something
wrong; `window.chrome`, plugins, permissions, `webdriver` and connection are
native in supported Chrome (current stable and the two majors before it), so
no repair script ships for them. An evasion stays only if a probe shows it
changes something on a supported Chrome. Timezone comes only from
`Emulation.setTimezoneOverride`. Never define properties on instances.
Each page auto-attaches its out-of-process iframes, dedicated workers and
service workers (`Session::set_up_children`): iframes get the page's overrides
and evasion script (`runImmediately`, after `Page.enable`), workers the CPU
and user-agent overrides and `build_worker_evasion_script`. Every setup
command is queued before `Runtime.runIfWaitingForDebugger`: a paused service
worker answers nothing until it resumes, then runs the queue before its own
script. Shared workers belong to no page: a browser-level auto-attach
(`set_up_shared_workers`) gives them the same worker setup. While it is on,
Chrome holds every new page, popups included, until an attached client
resumes it (whatever `waitForDebuggerOnStart` says), so its filter includes
pages: a popup (a page with an `openerId`) gets its context's iframe setup on
that session before it resumes (`PopupTargets` keeps `attach_page` from adding
the script twice), other pages resume at once. These listeners read
`Transport::subscribe_attachments` (only attach/detach events, unbounded), not
the broadcast channel, so they never wake for other events and never lag.

### Launch Flags
`CDPScreenshotNewSurface` is enabled (faster capture, no page-visible resize).
`RenderDocument` is disabled: a navigation reuses its frame host and costs
~30% less Chrome CPU (a page cannot tell).
`NetworkServiceInProcess2` runs the network service in the browser process
(~15 MiB and one process less per browser). `BackForwardCacheSize` keeps one
page per tab (Chrome keeps six, each with its renderer: a tab that browsed 8
heavy sites held ~1 GiB); `lifecycle::back_forward_cache_keeps_one_page`
pins it. Measured and not worth it (<10%): `--in-process-gpu`/`--no-zygote`,
`--process-per-site`, V8 heap flags, tile limits, memory-pressure purges.
eoka-owned profiles add `--no-startup-window` (no initial tab; Chrome answers
DevTools ~30ms sooner); durable profiles and `Mode::Plain` launches keep the window. Chrome's
sandbox costs ~20ms of startup and stays on by default.
On Unix every spawned Chrome also gets `--remote-debugging-pipe` with fd 3 on a
pipe only the owning `Child` holds (`tether_to_owner` in
`cdp/transport/process.rs`), so Chrome closes cleanly when its owner dies
without a `Drop` (`failure_injection::chrome_exits_cleanly_when_its_owner_is_killed`).
`chrome --version` runs once per executable; `browser/launch/version_cache.rs`
keys it by path, size and mtime (memory plus `~/.cache/eoka/chrome-version`).
Windows never runs it (`chrome.exe --version` starts the browser): the
version is the `a.b.c.d` directory beside `chrome.exe`.
A fresh profile's first navigation waits on Chrome creating its databases,
which is slow when `TMPDIR` (or `launch.runtime_dir`) is on a disk with costly fsync.
Background tabs run at full speed (`--disable-background-timer-throttling`,
`--disable-renderer-backgrounding`, `--disable-backgrounding-occluded-windows`):
stock throttling fires a hidden tab's timers ~1/s, which stalls tabs driven side
by side. A page could notice unthrottled timers in a hidden tab.
Headed launches add `--enable-unsafe-swiftshader`: without a usable GPU
(Xvfb, VMs) headed Chrome otherwise has no WebGL; headless already falls back.
`--disable-dev-shm-usage` is added only when `/dev/shm` is under 512 MiB
(containers); `--use-mock-keychain` only on macOS. A flag stays only if its
switch exists in Chrome or a check shows its effect where it acts.
No `--disable-ipc-flooding-protection` or `--disable-popup-blocking`: detectors flag
both, so script-opened popups need a user gesture (tests click). User `--disable-features`, `--enable-features`, `--disable-blink-features`,
`--enable-blink-features` and `--blink-settings` in `extra_args` are merged
into eoka's (Chrome keeps only the last copy of a switch); a user entry
replaces eoka's entry of the same name.

### Fingerprint Persistence
A durable profile stores its identity in `.eoka-fingerprint.json` (0600). Only
an explicitly configured user agent must match it; the detected Chrome version
updates it. With no user agent configured an identity claims the host's
platform (or, when connecting, the running Chrome's own user agent), never a
random one. macOS identities on a Mac host report its CPU architecture;
claimed ones elsewhere use Apple-silicon renderers and `arm`.

### Text Finding Priority
`src/page/text_candidates.js` is shared by every text locator (`element`,
`wait_until`, actions), in the isolated world:
1. Interactive elements: `a, button, input[type="submit"], input[type="button"], [role="button"], [onclick]`
2. Otherwise the innermost static match among `div, span, p, label, h1-h6, li, td, th`
Locator queries (`src/action/resolve.js`) search the document and every
shadow root in composed order; closed roots come in from CDP
(`DOM.describeNode` with `pierce`) only when the open search misses, and with
no `frame_id` child frames are searched next, the first frame with a match
answering (`query` in `src/action/locator.rs`); role and label queries compute implicit ARIA
roles and a simplified accessible name there, skipping elements hidden from
assistive technology.
Arguments reach page scripts as JSON, never spliced into source.

### Error Handling
Chrome reports lifecycle conditions only as message text. The shared
classification (session gone, context lost, node gone, not rendered) lives in
`src/error/classify.rs`: `CdpFailure` plus the narrower checks frame discovery,
navigation races and recording start need. Add Chrome text
there, never at a call site; eoka's own conditions match on `ErrorCode`.
CDP "box model" errors count as an unavailable element.
Classification gates on `Error::raised_by_chrome()` (a `cdp_error` or
`javascript_error`), never on message text alone.

## Error Types

One struct: `Error { message, detail: Detail, source }`; `code()` is
`detail.code()`, so the code and detail cannot disagree. `message()` is the
raw text (Chrome's message, the transport context, an element error's full
text; an action or retry returns its cause's). Accessors: `detail()`,
`receipt()`/`cause()` (action and retry), `cdp_context() -> Option<(method, code)>`
and `std::error::Error::source` (inner error, else io/serde).

```rust
Detail::Code(code)                            // any code no other variant owns
Detail::Cdp { method, code }                  // cdp_error: Chrome protocol errors, eoka invariants
Detail::JavaScript { line, column }           // javascript_error: page JS exceptions
Detail::Action { code, receipt, cause }       // action failures; code is the action code
Detail::ElementNotFound { selector }          // element_not_found
Detail::ElementNotVisible { selector }        // element_not_visible
Detail::ValueMismatch { selector, expected_chars, actual_chars } // never the values
Detail::TooLarge { maximum_bytes }            // result_too_large
Detail::RetryExhausted { attempts, last }     // retry_exhausted
Detail::Patching { operation }                // patching
```

Every constructor is `pub(crate)`: only eoka raises `Error` (plus the `From`
io/serde conversions); eoka-tools wraps it in its own error type. Raise new
eoka-side failures with `Error::coded(ErrorCode::X, msg)` (or
`Error::timeout`/`Error::launch`), never with a code prefix inside
`Error::cdp_msg`; `coded` debug-asserts that no `Detail` variant owns the code
(`ErrorCode::has_detail`). Other constructors: `cdp`, `cdp_msg`, `javascript`,
`javascript_exception`, `transport`, `transport_io`, `observer`,
`element_not_found`, `element_not_visible`, `invalid_url`, `value_mismatch`,
`too_large`, `retry_exhausted`, `action`, `chrome_not_found`, `patching`.
Recording failures are coded errors (`src/recording/error.rs`). Downstream
tests build errors and receipts through `eoka::testing` (feature `test-util`,
`#[doc(hidden)]`, unsupported). `Display` keeps each former variant's text byte
for byte (`src/error/tests.rs` pins it). `ErrorCode` compares equal to its
snake_case string and implements `FromStr`/`Deserialize`. Element
not-found/not-visible carry their codes outside actions too; inside an action
they map to `target_unavailable`, and
`cdp_error`/`javascript_error`/`transport`/`io`/`serialization`/`patching`/`retry_exhausted`
to `action_failed`. `Error::is_retryable` follows `ErrorCode::is_transient`
(an action only when `NotSent`, never raw input) and drives `with_retry`.

Receipts (`src/action/types/receipt.rs`) are typed: `ActionKind`, `Evidence`,
`ClickEffect`, `SystemTime`/`Duration`; serde keeps the wire shape
(`snake_case` strings, `started_at_ms`/`finished_at_ms`/`elapsed_ms`).
`ActionReceipt::new` is `pub(crate)`.

## Evasion Scripts

JavaScript lives in `src/stealth/evasions/scripts/`; the constants and script
assembly remain in `src/stealth/evasions.rs`. `include_str!` embeds these assets
at compile time, so no runtime file reads are needed.

| Script | Purpose |
|--------|---------|
| `NATIVE_TOSTRING_EVASION` | Prelude: patch helpers and native `toString` |
| `NAVIGATOR_PROPS_EVASION` | languages (one cached frozen array), platform, device memory; pages and workers |
| `BATTERY_EVASION` | navigator.getBattery() |
| `WEBGL_EVASION` | WebGL vendor/renderer, gated by `fingerprint_spoofing` (default on); also in workers |
| `CANVAS_EVASION` / `AUDIO_EVASION` | Noise gated by `fingerprint_noise` (default off: CreepJS catches it); canvas (HTML and `OffscreenCanvas`) also in workers |
| `SPEECH_EVASION` | speechSynthesis.getVoices() |
| `MEDIA_DEVICES_EVASION` | mediaDevices.enumerateDevices() |
| `BLUETOOTH_EVASION` | navigator.bluetooth API |
| `KEYBOARD_EVASION` | navigator.keyboard.getLayoutMap() |

The constants are crate-private; `eoka::stealth` exports only the assembled
`build_evasion_script`/`build_evasion_script_for`.

## Common Tasks

### Add new CDP command
Callers can send any command themselves through `eoka::cdp::Command` and
`Session::execute`; eoka's own schemas stay crate-private.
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
3. Update the matching guide in `docs/`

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
- `aho-corasick` - binary patching (feature `patcher`)
- `memmap2` - memory-mapped file I/O for the patcher (feature `patcher`)
- `fastrand` - human simulation randomness
- `base64` - screenshot/response encoding
- `tracing` - logging

## Exported Types

Modules are private (`#![deny(unnameable_types)]` keeps every public type
nameable); the `pub use` block in `src/lib.rs` (grouped by task: launch and
config, pages, locate and act, network, capture and recording, errors) is the
API, plus the flat `eoka::cdp` escape hatch (with the typed `Command`) and
`eoka::stealth` (`Human`, `HumanSpeed`, `Fingerprint` and its field types,
`find_chrome`, `build_evasion_script(_for)`, `random_user_agent`,
`ChromePatcher`). Highlights:
`Browser`, `Page`, `Eval`, `Frame`, `FrameSession`, `Element`, `BoundingBox`, `Locator`, `Action`, `ActionCall`,
`ActionOptions`, `ActionReceipt`, `Expectation`, `Destination`,
`InputMode`, `ActionKind`, `Evidence`, `ClickEffect`, `ObserverFuture`, `Error`, `Detail`, `ErrorCode`, `Result`, `RequestCapture`,
`RequestCaptureOptions`, `BrowserSession`, `SessionCookie`,
`DownloadWatch`, `FetchRequest`, `FrameResponseCapture`, `Mode`, `Proxy`,
`NativeRecording`, `Screenshot` (with `ScreenshotExtent`), `WaitUntil`,
`Mouse`, `Keyboard`, `DialogResponse`, `with_retry`, `Fingerprint`, `HumanSpeed` and
`BrowserConfig` (with `Mode`, `Stealth`, `LaunchOptions`, `Profile`,
`Viewport`, `Endpoint`, and the `Launch`/`Connect` builders); `eoka::cdp` also exports `Command`, `CdpProxy`, `CdpProxyOptions`,
`ProxyMode` and `RuntimeMode`.
