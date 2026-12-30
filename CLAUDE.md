# CLAUDE.md

Guidance for Claude Code when working with this repository. The user guides
in `docs/` are the API reference; rustdoc on each item is the contract. This
file holds what neither says: how to build, where things live, and why.

## Build & Test

MSRV 1.85 (CI checks the library on 1.85.0); the committed `Cargo.lock` is
what CI uses. Unit tests (`cargo test --lib`, alias `cargo t`) need no
browser. Examples: `basic`, `detection_test` (`-- --visible`),
`rebrowser_test`, `request_capture`, `cart`, `export`, `population -- -n 20`,
`bench` (`--quick`, `--json`, `--only`; run with `--release`).

Clippy runs `pedantic` plus restriction lints aimed at generated code
(`[lints.clippy]` in `Cargo.toml`): no `unwrap`/`expect`/`panic` outside
tests, no string slicing by byte index, no `todo!`/`dbg!`, and every silenced
lint needs a scoped `#[expect(..., reason = "...")]` (`#[allow]` is refused).
Fix a hit rather than silencing it; prefer types that make the invariant
impossible to break over an `expect` that asserts it.

Pre-push gates (mirror `.github/workflows/ci.yml`; browser checks need Chrome
and Xvfb):

```bash
cargo fmt --all --check
cargo clippy --all-features --all-targets --locked -- -D warnings   # alias: cargo lint
cargo test --all-features --locked
cargo build --examples --locked
cargo clippy --no-default-features --lib --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked
cargo +1.85.0 check --lib --all-features --locked
cargo semver-checks check-release --all-features   # needs cargo-semver-checks
xvfb-run -a cargo test --all-features --locked --no-fail-fast --tests -- --ignored --test-threads=1
```

Browser tests are modules of one binary, `tests/integration/main.rs`
(`tests/integration/*.rs`); add new ones there. Run one file with
`cargo test --test integration -- --ignored page_coverage::`. Set
`EOKA_TEST_CHROME_PATH` to the pinned Chrome (under
`~/.cache/eoka/chrome-linux-x64-gnu-156.*`; a local beta may lack WebGL under
Xvfb) and run one Chrome suite at a time. Tests launch through
`support::pinned` (or `support::launch`/`browser`), never `Browser::launch`:
a runner's own Chrome can be mid-update, and only `runtime_launch.rs` tests
discovery. As root (cloud containers) set `EOKA_NO_SANDBOX=1`, which makes `LaunchOptions::default()` unsandboxed.
Cookie and lifecycle regressions use local HTTP fixtures. Chrome wrapper
scripts resolve to their ELF executable; keep that regression.

### CI, features, API snapshot and releases

The merge queue runs every job: fast
checks (fmt, clippy, Linux unit tests, semver, public-API snapshot, examples,
no-default-features, rustdoc, MSRV, cargo-deny), the browser suites (nextest,
four shards on Linux with two tests per core, two on macOS and four on Windows
with one, one retry reported as FLAKY) and downstream eoka-tools. Pull requests
run all but macOS, whose runners are slow to arrive; to test it before queueing,
start CI by hand on the branch (`workflow_dispatch`). A browser
test that asserts on wall-clock time or needs window focus goes in the
run-alone list in `.config/nextest.toml`. Wait for CI OK on the PR before queueing; a
`downstream-breaking` label lets a PR merge with downstream red. Pushes to main
skip macOS, which the queue just tested, unless the caches it writes change. CI pins
Chrome for Testing in `.github/chrome-version`.

`patcher`, `cdp-proxy` and `recording` are default features; gate new code of
those subsystems with `#[cfg(feature = "...")]`. Without `recording`,
`src/recording/disabled.rs` stands in so `cdp/connection.rs` needs no cfg.
`LaunchOptions::patch_binary` exists without `patcher` and fails the launch.

`public-api.txt` is the whole public surface (CI job "Public API snapshot").
After a public API change, regenerate it:

```bash
rustup toolchain install nightly-2026-12-07 --profile minimal
cargo install cargo-public-api --version 0.53.0 --locked
cargo +nightly-2026-12-07 public-api --all-features -s \
  --omit blanket-impls,auto-trait-impls,auto-derived-impls > public-api.txt
```

Growing public structs and enums are `#[non_exhaustive]`; a struct users build
gets a constructor or `Default`. A breaking change needs a minor bump (0.x)
in the same PR unless main already carries the unreleased next minor (the
Semver job checks against crates.io; the label does not waive it). Changes go
under `## [Unreleased]` in `CHANGELOG.md`; merging publishes nothing, and the
weekly Release train PR dates the heading (`RELEASING.md`). The eoka-tools
port of unreleased breaking changes lives on eoka-tools' `eoka-next` branch
(merge, don't rebase).

Guides: every ```` ```rust ```` block in `docs/*.md` compiles as a doctest
(`src/guides.rs` writes `tests/guide_snippets.md`). After editing a guide run
`EOKA_UPDATE_GUIDES=1 cargo test --lib guides` and commit the result. Document
a new public method in the matching guide. Types that derive `JsonSchema`
keep `# Examples` on their `impl` block: the type doc becomes the schema
description agents read. Examples wait on page state, never on sleeps.

## Architecture

```
src/
├── lib.rs              # Module list and the `pub use` block: the whole public API
├── config.rs           # BrowserConfig, Mode/Stealth, LaunchOptions, Profile, Viewport, Proxy, Endpoint
├── browser.rs          # Browser, tabs, session setup; browser/start.rs: Launch/Connect builders
├── browser/            # launch (+ args, version cache), discovery, context, geo, pool
├── proxy_pool.rs       # ProxyPool: BYO proxies, rotation, sticky keys, cooldown
├── page.rs, page/      # Page; evaluate.rs (Eval), frames.rs, wait.rs, input/, text_candidates.js
├── element.rs          # Element handles, pinned to backend node ids
├── action/             # Action engine: call (ActionCall), runner, perform, locator, effects, destination
├── network.rs, network/ # RequestCapture
├── recording.rs        # Native MP4 recording (feature `recording`)
├── session.rs          # Cookie import/export; session/matching.rs scopes cookies
├── error.rs, error/    # Error + Detail; code.rs (ErrorCode), classify.rs (Chrome error text)
├── ids.rs              # Typed ids (TargetId, FrameId, SessionId, ...)
├── util.rs             # lock_unpoisoned, spawn_detached, deadline_after, Redacted, write_private
├── cdp/                # transport (+ reader, writer, pending, interception, pause_body, process), connection,
│                       # command (public escape hatch), proxy (feature `cdp-proxy`), headers,
│                       # network_idle, discover, profile, types/ (hand-written CDP schemas)
└── stealth/            # evasions (+ scripts/*.js), patcher (feature `patcher`), human (+ profile.rs),
                        # fingerprint (+ catalog.rs)
```

## Action contract

`docs/actions.md` and the rustdoc of `ActionCall` (`src/action/call.rs`),
`Page::act` and `Eval` (`src/page/evaluate.rs`) state the contract. Rules for
changing it:

- Every action method on `Locator`, `Element`, `goto` and `act` returns the one
  builder, `ActionCall`. `Page` has no element shortcuts; a new `Page` method
  must not duplicate a locator, `act`, an `Expectation` or a config field. No
  method name carries a pace (`.human()` does).
- A plain `.await` proves dispatch only (`OutcomeUnknown`) unless the action
  verifies itself (fill, select, upload, focus, hover, scroll, navigation).
- Locators, finders, waits and `Element` reads resolve in one cached isolated
  world per frame (`src/action/locator.rs`), never the page's main world.
  Text locators share `src/page/text_candidates.js`; queries
  (`src/action/resolve.js`) walk shadow roots in composed order, closed roots
  via CDP only when the open search misses. A role query that misses goes on to
  the full accessible names (`src/action/exposed_names.js`). Arguments reach
  page scripts as JSON, never spliced into source.
- A script of 256 bytes or more travels once per world and is then called by
  name (`src/action/locator/world/kept.rs`); a new world gets it again. Chrome
  gives every client of a page the same world, so names in it start with `mark()`.
- Waiting has one entry, `Page::wait_until(Expectation)`; waits and action
  expectations share one poll loop (`src/page/wait.rs`). There is no sleep
  helper.
- Human input has one timing profile (`src/stealth/human/profile.rs`), and
  every input event is built by `page/input/coordinated.rs`. Chrome answers a
  pointer move only once the process of the frame under it has, never for an
  iframe that hangs: send a row of moves through `Moves`, which does not wait
  for one that a later move has passed. `drag_by`'s path
  shape is what the eoka-tools solvers depend on.
- A hidden tab draws no frames and holds each pointer move for 5s, so an
  action shows its tab first and keeps the window's front until its input is
  out (`src/cdp/window_turns.rs`). Never bring a tab to the front without a turn.
- `with_retry` retries only `Error::is_retryable`: never input that may have
  landed. Persistence and file policy live in eoka-tools, not here.
- Browser regressions for actions live in `tests/integration/page_coverage.rs`.

## Key design decisions

**CDP command filtering.** Under `Mode::Stealth`, `is_blocked` in
`src/cdp/transport.rs` refuses `Runtime`, `Debugger`, `HeapProfiler`,
`Profiler` and `Console` enable/disable (`Runtime.enable` is detectable).
`Mode::Plain` (also the default of `Browser::connect`) does not filter.
Identity settings live in `Stealth`, so a plain config cannot carry them.

**Transport.** An ephemeral stealth launch on Unix talks over Chrome's
`DevTools` pipe (`transport/pipe.rs`, NUL-framed JSON on fds 3/4), so no
local process can reach it; durable profiles, plain mode, Windows and an
explicit `--remote-debugging-port` use the WebSocket. One writer task owns the socket, with a priority lane for
pongs and automatic Fetch replies. Events are broadcast as `Arc<CdpEvent>`; a
lagging subscriber must recover (rescan targets, re-read the frame tree), not
fail a dispatched action. Pending commands fail with `target_crashed` on
`Inspector.targetCrashed`, and a crashed session refuses renderer-side
commands until it reloads (`pending::survives_crash` lists the browser-side
ones). A renderer-side command waiting 5s sends a `Runtime.evaluate("0")`
probe; no answer in 5s fails it with `unresponsive`, on a remote Chrome only
once what it sent before has arrived (`caught_up`). An iframe's own frame tree
is asked with 2s and 2s (`Transport::ask_frame`). The question then stays open,
and until its answer comes the iframe is silent: listed, passed over by searches,
its commands refused. One where a search found something before
(`SilentFrames::is_used`) gets the usual 5s and 5s, and a miss that passed over it
is no answer (`src/action/locator/unread.rs`). A connected Chrome
(never a launched one) that owes a reply and sends no byte for 5s gets a
WebSocket ping and a `Browser.getVersion`; after 30s of silence, commands that
only read are refused until a byte arrives, and the socket is never closed for
it (`transport/link.rs`). A connected Chrome that takes 20ms or more to answer
gets `permessage-deflate` (`transport/deflate.rs`): tungstenite lacks it, so
compressed frames are inflated into plain ones below it and sent as raw frames
above it. Nearby it costs more than it saves (a 10 MB reply takes 2.2 times as
long, mostly in Chrome). Loopback says nothing about distance (SSH tunnels),
so a slow upgrade at `/devtools/` is repeated once with the offer. The reader counts
main-frame navigations per session (`document_epoch`); an `Element` is
`target_stale` once it changes, since a new renderer reuses node ids. A
connected Chrome gone silent keeps its connection (`transport/link.rs`) until the
same browser has kept answering `/json/version` at its address for longer than
TCP waits between retries (`transport/outlived.rs`). Command
ids use 1..=999,999,999 and automatic replies 1e9..=i32::MAX (DevTools drops
ids above int32). `tests/integration/failure_injection.rs` covers these paths.

**Socket messages.** The idle monitor's `Network.enable` makes Chrome send every
WebSocket and server-sent message in full, and no option leaves them out. On a
distant link (`Transport::distance`), once they hold up Chrome's answers, that
tab's monitoring moves to a hidden page in Chrome
(`src/cdp/network_idle/filter.rs`), which relays all other events. It shows up
nowhere in the browser (no tab, window, history entry or extension event), and
closes itself after 5 minutes without a keep-alive, since Chrome keeps the
targets of a dead connection that nobody closed. Never pause `Network` instead:
nothing in CDP lists the requests already running, so an idle wait would end
early. If the hidden page dies, idle waits fail until the next navigation.

**X-Client-Data.** Left alone: a real install sends it, and Fetch cannot strip
it. Launches pass `--disable-field-trial-config`. Fetch is enabled only for
proxy credentials.

**Proxies.** Credentials answer only explicit `Proxy` challenges; `Server`,
missing and unknown sources get `CancelAuth`. Credentials keep Fetch on for a
page's whole life: with it off, one repeated challenge suspends the request
forever and Chrome forgets the login. So every upload's body reaches eoka;
`transport/pause_body.rs` drops it on arrival unless a Fetch route is
installed. With a proxy, Chrome runs with
`--webrtc-ip-handling-policy=disable_non_proxied_udp`. A context's own proxy
credentials are registered per session, so its challenges never get the
browser's. A context with its own identity has its own `SessionSetup`;
Chrome never shares a renderer between contexts, so identities cannot bleed
(`tests/integration/proxy_contexts.rs`).

**Binary patching.** Opt-in. Stock Chrome has no automation markers; the
patcher only rewrites ChromeDriver's `$cdc_`/`$wdc_`/`$chromeDriver` in
non-executable sections of parsed ELF/Mach-O/PE binaries, cached and verified
by content hash. A patched launch never borrows a running durable-profile
Chrome.

**Evasions.** Patch interface prototypes through `_eoka_patchMethod` and
`_eoka_patchGetter` (native name, length and `toString` in every realm), and
only where Chrome reports something wrong; never define properties on
instances. An evasion stays only if a probe shows it changes something on a
supported Chrome (current stable and the two majors before). Timezone comes
only from `Emulation.setTimezoneOverride`. Pages auto-attach their OOPIFs and
workers (`Session::set_up_children`); every setup command is queued before
`Runtime.runIfWaitingForDebugger`. Frame reads reuse those iframe sessions
(`Session::held_frame`) and look the frame up again when it left one. Shared
workers get a browser-level auto-attach, which also holds new pages, so popups get their context's setup
before they resume. In a shared Chrome another client's are left to it for 2s:
resuming them can start them before their owner has set them up. Every such
client holds every other's new pages, so a suspended one (SIGSTOP, a debugger)
blocks them all; `waitForDebuggerOnStart: false` would avoid that, but then
`noopener` and `target=_blank` popups run with the host's identity
(`tests/integration/shared_chrome.rs`). Those listeners read
`Transport::subscribe_attachments`, not the broadcast channel. Add an evasion
as a script in `src/stealth/evasions/scripts/`, wire it in
`build_evasion_script()`, and check it with `cargo run --example rebrowser_test` and `detection_test`.

**Launch flags.** A flag stays only if its switch exists in Chrome and a check
shows its effect. Notable: `CDPScreenshotNewSurface`, `RenderDocument`
disabled (a navigation reuses its frame host, ~30% less Chrome CPU),
`WebUIOmniboxPopup` and `WebUIOmniboxAimPopup` disabled (their hidden pages
take ~24 and ~35 MiB),
`NetworkServiceInProcess2` (one process and ~15 MiB less),
`BackForwardCacheSize` of one page per tab, `--no-startup-window` for
eoka-owned profiles, unthrottled background tabs (tabs driven side by side),
`--enable-unsafe-swiftshader` when headed (WebGL without a GPU), and
`--disable-dev-shm-usage` only when `/dev/shm` is under 512 MiB. On macOS
`MacAppCodeSignClone` is disabled: branded Chrome copies its ~700 MB bundle
into the user temp dir at launch and only a normal quit deletes it, so
killed Chromes piled up copies. Never
`--disable-ipc-flooding-protection` or `--disable-popup-blocking`: detectors
flag both. User feature/blink flags in `extra_args` merge into eoka's. On Unix
Chrome's fd 3 is a pipe only its owner holds (`ChildStdin`, or the pipe
transport's writer), so Chrome exits with its owner. `chrome --version` runs once per executable (cached by path, size
and mtime); Windows reads the version directory instead. Measured and not
worth it: `--in-process-gpu`, `--no-zygote`, `--process-per-site`, V8 heap
flags, tile limits, memory-pressure purges.

**Fingerprint persistence.** A durable profile stores its identity in
`.eoka-fingerprint.json` (0600). Without a configured user agent an identity
claims the host's platform (or a connected Chrome's own user agent), never a
random one.

**Errors.** One struct, `Error { message, detail: Detail, source }`; `code()`
comes from the detail, so they cannot disagree. Constructors are
`pub(crate)`; raise eoka-side failures with `Error::coded(ErrorCode::X, msg)`
(it debug-asserts no `Detail` variant owns the code), never with a code
prefix in a message. Chrome reports lifecycle conditions only as text: add
that text to `src/error/classify.rs`, never at a call site, and gate on
`Error::raised_by_chrome()`. `Display` text is pinned in `src/error/tests.rs`.
Downstream tests build errors and receipts through `eoka::testing` (feature
`test-util`).

## Adding a CDP command

Callers can send any command through `eoka::cdp::Command` and
`Session::execute`. For eoka's own use, add types to `src/cdp/types/`, the
`Session` method to `src/cdp/connection/`, and check whether `is_blocked`
should refuse it; Fetch routing policy lives in `transport/interception.rs`.
