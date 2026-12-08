# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

Next release: 0.27.0.

### Changed

- **One action builder.** Every action method on `Page`, `Locator` and
  `Element` returns `ActionCall`, awaited for an `ActionReceipt`:
  `page.locator("role:button:Log in").click().human().expect(Expectation::visible("#home")).timeout(Duration::from_secs(10)).await?`.
  - `ActionCall::expecting` is now `expect`; new `human()` (person-like
    pointer or typing, refused for actions without one), `strict()`
    (require an expectation, as `Page::act` does) and `options(..)`.
  - `Locator::click`, `fill`, `select`, `hover`, `type_text`, `focus`,
    `submit`, `scroll_into_view`, `upload` and `double_click` no longer take
    `ActionOptions`; chain `.expect(..)`, `.timeout(..)` or `.options(..)`
    (plus `.strict()` to keep the old expectation requirement). New
    `Locator::select_by_label` and `Locator::drag`.
  - `Page::fill`, `select`, `hover`, `upload`, `goto`, `goto_with_headers`,
    `goto_with_referrer`, `reload`, `back` and `forward`, and `Element::focus`
    and `scroll_into_view`, return the builder (and so the receipt) instead of
    `Result<()>`.
  - `Page::select` takes any number of values; `select_multiple` and
    `select_by_text` are gone (`locator(..).select_by_label(..)`).
    `upload_file`/`upload_files` are one `Page::upload(target, files)`.
    `Element::human_click()` is `click().human()`.
- **One locator entry.** `Page::locator`, `find`, `find_all`, `exists` and the
  page action methods take `impl Into<LocatorSpec>`: a `LocatorSpec`, or a
  selector string (CSS, or a one-line locator such as `text:Save` when it is
  not valid CSS). `locator_text`, `locator_role`, `locator_role_named`,
  `locator_label` and `locator_spec` are removed.
- **Expectation constructors**: `Expectation::visible`, `hidden`, `focused`,
  `enabled`, `disabled`, `url`, `url_contains`, `text`, `text_contains`,
  `value`, `checked`, `selected` and `all`, taking selector strings.
- **A smaller `Action` enum** (13 kinds), with public constructors
  (`Action::click`, `double_click`, `hover`, `fill`, `type_text`,
  `insert_text`, `select`, `press_key`, `navigate`, `reload`, `back`,
  `forward`):
  - `Back`, `Forward` and `Reload` are `History { delta }` (-1, 1, 0).
  - `SelectOption` and `SelectText` are `Select { values, by }` with
    `OptionMatch::{Value, Label, ValueOrLabel}`; every value must match
    exactly one enabled option.
  - `InsertText` is `Type { target: None, .. }`, which now honours
    `input_mode`.
  - `NavigateWithHeaders` is `Navigate { headers, .. }` (with a referrer too).
  - `Click { human, double }` is `Click { pace: Pace, count: ClickCount }`,
    and `Hover { human }` is `Hover { pace }`.
  - Serialized actions leave default fields out. JSON and YAML written for
    0.26 (the old kinds, `human`, `double`) still deserialize.
  - Receipts still name a history move of -1, 1 or 0 `back`, `forward` or
    `reload`; a select receipt says `select` (was `select_option` or
    `select_text`), and typing into the focused control says `type` (was
    `insert_text`).
- `StealthConfig` is split into `BrowserConfig`, whose fields say what they
  act on, so a plain session cannot carry fingerprint settings:
  - `mode: Mode` is `Mode::Stealth(Stealth)` (the default) or `Mode::Plain`.
    `Stealth` holds the identity settings (`fingerprint_spoofing`,
    `fingerprint_noise`, `user_agent`, `timezone`, `geo_align`,
    `patch_binary`); `config.stealth()` / `stealth_mut()` reach them.
  - `launch: LaunchOptions` holds `headless`, `chrome_path`, `runtime_dir`,
    `sandbox`, `extra_args` and `profile`. Paths are `PathBuf`.
  - `profile: Profile` replaces `user_data_dir` and `profile_dir`:
    `Profile::Ephemeral` (default) or `Profile::Durable { user_data_dir,
    profile }` (`Profile::durable(dir)`).
  - `viewport: Viewport` replaces `viewport_width`, `viewport_height` and
    `device_scale_factor`.
  - `proxy`, `cdp_timeout`, `ignore_cert_errors` and `debug_dir` (now a
    `PathBuf`) stay at the top. `StealthConfig::live()` is
    `BrowserConfig::plain()`; `minimal()` is gone (set
    `fingerprint_spoofing = false` and `launch.headless = false`).
- Seven `Browser` constructors become three. `Browser::launch()` and
  `Browser::launch_with(|config| ..)` return a `Launch`, and
  `Browser::connect(endpoint)` a `Connect`; both run when awaited and take a
  whole config with `.config(..)`. `connect` takes an `Endpoint`: a port
  (`Browser::connect(9222)`, HTTP discovery) or a WebSocket URL.

  | 0.26 | 0.27 |
  |---|---|
  | `Browser::launch_with_config(c)` | `Browser::launch().config(c)` |
  | `Browser::connect(url)` | `Browser::connect(url)` |
  | `Browser::connect_with_config(url, c)` | `Browser::connect(url).config(c)` |
  | `Browser::connect_port(port)` | `Browser::connect(port)` |
  | `Browser::connect_port_with_config(port, c)` | `Browser::connect(port).config(c)` |
- `stealth::build_evasion_script` and `build_evasion_script_for` take a
  `&Stealth` instead of the whole config.

## [0.26.0] - 2026-12-07

### Changed

- A locator that matches nothing fails after 5s instead of waiting out the
  30s action deadline, with `target_unavailable` and a message naming the
  locator and up to three similar ones: `placeholder:Search matched nothing
  after 5s; similar: placeholder:Search products`. The wait restarts on
  navigation and lasts while the document is loading, so late elements still
  resolve. `ActionOptions::missing_target_ms` (`with_missing_target_ms`)
  sets it; targets that exist but are hidden, disabled or covered still wait
  for the deadline.

## [0.25.0] - 2026-12-07

### Changed

- Locators, finders and expectations reach closed shadow roots and child
  frames, the places `Accessibility.getFullAXTree` (and eoka-tools' `view`)
  already showed. A query that finds nothing in the top document's open DOM
  searches its closed shadow roots, then each child frame in tree order
  (same-process and out-of-process), and the first frame with a match
  answers. `page.locator_text("Claim coupon")` clicks a button in an iframe,
  and `Expectation::Visible` with `text:Claimed!` verifies it, instead of
  both waiting out the deadline. A query that matches in the top document
  behaves as before; `in_frame` still searches one frame only. `count()` and
  `all()` follow the same rule, and an `Element` found in a frame keeps its
  frame (its `center`, `bounding_box` and `outer_html` work in
  out-of-process frames too).

## [0.24.2] - 2026-12-07

### Changed

- Selector parameters take one-line locators. `page.click("text:Log in")`,
  `page.locator("label:Email")` and the SDKs' CSS targets read a prefixed
  string that is not valid CSS as its locator instead of failing with
  `invalid CSS selector`. Valid CSS keeps its meaning. `docs/actions.md`
  states the one rule for bare and prefixed strings.

## [0.24.1] - 2026-12-07

### Changed

- A verification timeout says what the page showed: `Action deadline
  exceeded during verification; last seen: css:#flash text was "Invalid
  credentials"`. `wait_for_expectation` timeouts do the same. Text is
  trimmed to 120 characters, and a form value is reported only by its
  length.
- An action error whose cause has the same code no longer repeats it
  (`Action invalid_argument: invalid_argument: …` is now
  `Action invalid_argument: …`).
- A selector that does not parse is named in the error. When a CSS-only
  method such as `page.click` gets a one-line locator (`text:Log in`), the
  error names `page.locator_spec` as the call that takes it.

## [0.24.0] - 2026-12-07

### Changed (breaking)

- `eoka::cdp::CdpMessage` is now the struct `eoka::cdp::CdpEvent { method,
  params, session_id }`. Its `Response` variant was never sent:
  `Transport::subscribe` only ever broadcast events. Replace
  `CdpMessage::Event { .. }` patterns with `CdpEvent { .. }` and drop the
  `if let`/wildcard arms that skipped responses.

### Documentation

- The README's examples compile as doctests, and a unit test keeps its
  install line on the current minor version.
- README is now a short landing page; the API reference moved into topic
  guides under `docs/` (actions, pages, network, browser, configuration).
  Version-labelled sections were folded into the topics they describe, and
  stale detection numbers and the old `eoka-agent` ecosystem entry were
  replaced.

## [0.23.2] - 2026-12-07

### Added

- `LocatorSpec` has a one-line form: `css:#save`, `text:Save`,
  `role:button:Save`, `label:Email`, `placeholder:Search`, `id:login`.
  `str::parse` reads it, `Display` writes it, and deserialization accepts it
  wherever a locator object goes, so an expectation can be
  `{"kind":"text","target":"css:#status","value":"Saved"}`. Serialization is
  unchanged (always the object), and the JSON schema lists both forms. A
  string without a known prefix is refused with the list of forms.

### Changed

- An action that runs out of time waiting for its target names it:
  `Action deadline exceeded during preparation: target not found (css:#save)`.
- Chrome refusing to start as root without `--no-sandbox` now says to run as
  a non-root user or set `sandbox = false`.

## [0.23.1] - 2026-12-07

### Fixed

- Shared workers get the page's identity. They belong to no page, so only a
  browser-level auto-attach reaches them; it now pauses each one and applies
  the worker setup before its script runs. With browser-level auto-attach on,
  Chrome holds every new page (a click-opened popup included) until an
  attached client resumes it, so pages are attached too and resumed at once;
  excluding them left popups held and the opener's click hanging.
- A click whose handler closes its own window (`window.open(..);
  window.close()`) no longer fails when the window's session ends before
  Chrome answers the mouse release: the press landed, so the click counts as
  dispatched and its expectation decides the outcome.
- An action with an expectation no longer fails before dispatch when the
  page's context is replaced while it checks whether the expectation already
  holds (seen on a fresh page's first click). The check runs again within the
  action's deadline; nothing was sent yet.

## [0.23.0] - 2026-12-07

CreepJS now reports 0% headless, 0%
stealth and no lies in both headless and headed launches (was 33% and
20-40%, with lies on 22 APIs), and Sannysoft passes every row headed as well
as headless (it failed both WebGL rows headed).

### Changed

- **Breaking:** canvas and audio noise is off by default, behind the new
  `StealthConfig::fingerprint_noise` field (a struct literal needs it, or
  `..Default::default()`). CreepJS catches the noise (pixels that do not read
  back as drawn, a zero-frequency oscillator that is not silent,
  `getChannelData` and `copyFromChannel` disagreeing) and counts it as a lie,
  while unnoised values are shared by every browser on the same hardware.
  `fingerprint_spoofing` now gates only the WebGL vendor/renderer. Set
  `fingerprint_noise = true` for the old behaviour.
- **Breaking:** `StealthConfig`, `Proxy`, `Fingerprint` and `Platform` are
  `#[non_exhaustive]`, so the next setting, identity field or platform is not
  a breaking change. Struct literals no longer compile outside eoka: start
  from `StealthConfig::default()` (or `minimal()`, `visible()`, `live()`) and
  set fields, configure inside `Browser::launch_with`, and build a `Proxy`
  with `Proxy::new(..).with_credentials(..)`. A `match` on `Platform` needs a
  wildcard arm.

### Fixed

- Service workers get the page's identity. eoka set up only dedicated
  workers, so a service worker reported the host's platform, CPU count,
  memory, client hints and WebGL renderer; CreepJS reads its worker values
  from a service worker and scored the mismatch as stealth (and, with
  SwiftShader, as headless). The setup commands are queued before the paused
  worker resumes, so they apply before the worker's own script runs.
- Replaced members no longer show their JavaScript source to another realm.
  A fresh iframe's own `Function.prototype.toString` printed the source of
  every eoka replacement (`toString` itself included), which CreepJS counts
  as a lie on each patched API and which turned `navigator.webdriver` into a
  "webdriver is on" verdict. Replacements are now proxies over the native
  functions, which every realm prints as native code; a cyclic prototype
  chain is still refused as for a real function. `toString` called on an
  object that inherits from a replacement throws from a frame named
  `Function.toString`, as in Chrome (V8 stops at a Proxy and named it
  `Object.toString`); CreepJS counted that as a lie on every patched API,
  so its lie list drops from 22 APIs to canvas and audio noise.
- Headed launches add `--enable-unsafe-swiftshader`. Headed Chrome on a host
  without a usable GPU (Xvfb, a VM, a server) refused the software fallback
  and had no WebGL at all, which no real desktop lacks; Sannysoft failed its
  WebGL vendor and renderer rows. Headless already fell back, and a machine
  with a GPU never takes the fallback.

## [0.22.0] - 2026-12-07

### Added

- **Breaking:** `ActionReceipt::effect`. A click without an expectation
  (`page.click(..).await`, `Element::click`, `explore`) now watches the page
  for up to 250ms after dispatch and names what it visibly did: `navigation`,
  `new_tab`, `download`, `form_submit`, `same_document_navigation`,
  `value_change`, `dom_change` or `none`. It ends early on a strong effect.
  DOM changes count only when the page was quiet before the input, so a
  page's own timers are not credited to the click. The outcome stays
  `OutcomeUnknown` and `verification` stays empty: an effect is a hint for
  exploration, not proof. A click with no visible effect now takes about
  250ms longer; one with an expectation is unchanged.
- **Breaking:** `Action`, `ActionOptions`, `ActionReceipt`, `ActionOutcome`,
  `DispatchState`, `Destination`, `Expectation`, `InputMode`, `LocatorQuery`
  and `LocatorSpec` are `#[non_exhaustive]`, so later fields and variants
  (like `effect`) no longer need a breaking release. Struct literals become
  `ActionOptions::expecting(..)`/`default()` with `with_timeout_ms`,
  `with_destination`, `with_wait_for_target`, `with_expect` and
  `with_observer`; `LocatorSpec::new(query)` with `in_frame` and `nth`; and
  `ActionReceipt::new(action, target_id)`. A `match` on these enums needs a
  wildcard arm; enum variants are still built as before.
- `Browser::new_context` returns a `BrowserContext`: isolated cookies,
  storage and cache in the same Chrome, with the browser's identity and proxy
  credentials. Opening one takes about 0.1s and needs no new process.
- `BrowserPool` keeps browsers launched with one `StealthConfig` ready, so
  `acquire` returns at once and a replacement launches in the background.

## [0.21.1] - 2026-12-06

### Added

- `Page::frame_sessions()` returns every frame of a page, in tree order, with
  the CDP session that owns its document (`FrameSession`). Out-of-process
  iframes stay attached while a returned value of theirs is alive. Callers
  can read each frame's accessibility tree and pin its nodes with
  `LocatorSpec { frame_id, .. }`, which agent tools need for cookie banners,
  logins and payment forms inside cross-site iframes.

### Fixed

- Pointer actions on a pinned node inside a closed shadow root no longer fail
  with "target covered": the hit test descends into the closed roots that hold
  the target (the target can reach them from inside), as it already did for
  open roots. Applies to actions, human aim and iframe owner checks.

## [0.21.0] - 2026-12-06

### Added

- **Breaking:** `LocatorQuery::Role` gains `name: Option<String>` and
  `exact: bool` (both default in JSON, so `{"kind":"role","role":"button"}`
  still parses). Role locators match implicit HTML roles (`a[href]` is a link,
  `button` and submit inputs are buttons, text inputs textboxes, `select` a
  combobox, `h1`..`h6` headings, ...) as well as the `role` attribute, filter
  by accessible name, and skip elements hidden from assistive technology, so a
  hidden duplicate no longer makes a match ambiguous.
- **Breaking:** `LocatorQuery::Label { text, exact }` finds a form control by
  its `<label>`, `aria-label` or `aria-labelledby` text.
- `LocatorSpec::role`, `role_named` and `label`; `Page::locator_role`,
  `locator_role_named` and `locator_label`; `Locator::all` and
  `Locator::count`.

### Changed

- **Breaking (behavior):** locators, `find`, `find_all`, `find_by_text`,
  waits and expectations search open shadow roots too, in composed order (a
  host's shadow matches follow the host). A selector that matched one element
  in the light DOM can now be ambiguous when a component's shadow tree holds
  another match; use `.first()`, `.nth(i)` or a narrower selector.
  Selectors still match within one root, so a combinator cannot cross a
  shadow boundary; closed roots stay out of reach.
- Internal cleanup of the action engine with no public API change:
  `run_action` is split into its retry loop and its intrinsic verification,
  click and hover share one aiming helper, inline page scripts became named
  constants, and the engine's pure logic gained unit tests.
- Internal cleanup of the transport, CDP session and launch code with no
  public API change: command params are serialized once, iframe/worker setup
  is built once per browser instead of per page, a durable profile's
  `SingletonLock` is read once, and the viewport/screenshot commands share
  one task path. A failed close of the temporary geo-alignment tab now logs a
  warning.

### Fixed

- DevTools HTTP discovery rejects a `Content-Length` that would overflow
  instead of panicking.
- Removing a runtime directory retries only on "directory not empty" (by
  `ErrorKind`), no longer on Linux's unrelated `EREMOTE`.
- `a_motion_moves_whole_pixels_and_never_repeats_a_position` no longer fails
  when its random start and end share a pixel.

## [0.20.0] - 2026-12-06

### Removed

- **Breaking:** `Fingerprint::fonts`, `screen_width`, `screen_height` and
  `color_depth`, and the platform font and screen-resolution tables behind
  them. Nothing read them: no evasion uses the font list since 0.19.0, the
  screen a page sees comes from the viewport, and Chrome reports its own
  color depth. Stored `.eoka-fingerprint.json` identities still load (the
  extra keys are ignored); eoka 0.19 cannot read an identity 0.20 writes.

### Changed

- Pages and dedicated workers run one navigator script, so the worker's
  `languages`, `language`, `platform` and `deviceMemory` come from the same
  code as the page's. `navigator.vendor` is no longer overridden: Chrome
  reports "Google Inc." natively, so the override changed nothing.
- `navigator.languages` is filled as JSON, like the other list placeholders.
- The patcher builds its marker matcher once with `LazyLock`.

### Added

- CI checks the public API with `cargo-semver-checks` against the newest
  release on crates.io; a breaking change without a minor version bump fails.

### Documentation

- README and CLAUDE.md document `InputMode::Human`'s real pace (about 240ms
  a character) and that a long human fill can outrun the default 30s action
  deadline.
- The 0.19.0 notes and `base_fonts_for` no longer say eoka bundles the Linux
  identity's fonts; eoka installs none, so a host without one measures it as
  its fallback.
- CLAUDE.md's API list defers to README, which gained the methods only the
  list had.

## [0.19.0] - 2026-12-01

`document.fonts.check` is native again: eoka's answers contradicted text
measurement.

### Removed

- **Breaking:** `FONTS_EVASION`. Stock Chrome's `FontFaceSet.check` skips
  platform fonts (Blink's `IsPlatformFamilyMatchAvailable`, Chrome 154
  through main) and answers true for every family the page did not register,
  installed or not. The hook answered from the identity's list instead, so
  it was a tell on every platform: false for an invented name, false for
  installed fonts the identity did not claim (Cantarell, Noto Sans Mono on a
  Linux host, which measure as present) and true for claimed fonts the host
  lacked (Ubuntu, FreeSerif, DejaVu Serif, DejaVu Sans Mono and Noto Mono
  measure as Liberation Serif here). Families a page registers report their
  load state, as before.

### Changed

- The Linux identity's `Fingerprint::fonts` is one fixed desktop set
  (Liberation Sans/Serif/Mono, DejaVu Sans, Noto Sans, Noto Serif,
  Noto Sans Mono, Noto Sans Arabic, Noto Color Emoji, Cantarell, Carlito,
  Caladea, Droid Sans Fallback, Droid Sans Thai), no longer rotated or
  trimmed per identity. No evasion reads the list.

## [0.18.0] - 2026-12-01

One input layer: every human-like path shares one profile, and every input
event is built in one place, as Puppeteer and Playwright build all actions on
one mouse and keyboard.

### Fixed

- `Human::type_text` sent only CDP `char` events, so a page saw `keypress`
  and `input` with an empty `code` and no `keydown` or `keyup`, which no
  keyboard produces. It now sends a trusted keydown/keyup pair per character,
  like `InputMode::Human`. A held Control, Alt or Meta now turns a typed
  character into a shortcut instead of inserting it. Each typed key is
  recorded as held until its keyup is sent, so a cancelled `type_text` or
  human `Fill`/`Type` leaves no key down after `release_all_inputs` (or
  the action's own cleanup). Like a held mouse button, a key left down by a
  cancelled `type_text` blocks the next high-level action until
  `release_all_inputs`. A `"\n"` in `type_text` is now the Enter key, so in
  an `<input>` it can submit the form, as a keyboard would.
- Capitals and shifted symbols typed by `Human::type_text` or
  `InputMode::Human` press Shift before the key and release it after, unless
  the caller already holds Shift. Before, they arrived with `shiftKey` set
  and no Shift key event, which no keyboard sends.
- Human clicks and hovers aim at a point inside the target, biased towards
  the centre and within its inner 60% (the centre if that point would miss
  the target), chosen once per action as an offset from the centre; the
  pre-press check still compares centres, so a target that grows on hover
  is clicked. Before, every click landed on the exact centre pixel.
  Non-human clicks still use the centre.
- Human paths no longer start with a mouse move to where the pointer already
  is, and a human hover no longer repeats its last point; a mouse never
  reports a move without movement. `drag_by` and `drag_horizontal_by`
  approach their start point on the same path.

### Changed

- Human input follows published human timing where a figure exists. All of
  it lives in `src/stealth/human/profile.rs`, shared by `page.human()`,
  `Action { human: true }` and `InputMode::Human` (both at
  `HumanSpeed::Normal`), and shadow clicks:
  - **Keys:** 239ms from one press to the next (SD 112ms) and 116ms held
    (SD 24ms), from 136M keystrokes in Dhakal et al., CHI 2018, which Camoufox
    also uses. Those SDs are across the study's typists; eoka draws every
    keystroke from them. A hold never leaves less than a 20–50ms gap before
    the next press. Before, keys stayed down 15–45ms. Shift leads its key by
    about 60ms and trails it by about 40ms (Camoufox's timing).
  - **Moves:** Fitts's law at 220ms per bit, i.e. a throughput of about
    4.5 bits/s (Soukoreff & MacKenzie 2004 report 3.7–4.9 for the mouse), for
    the distance and the target's extent along the approach. Speed rises and
    falls in a bell, with minimum-jerk timing (Flash & Hogan 1985).
    Positions are scheduled every ~8ms like a 125 Hz mouse, against the
    clock: Chrome acknowledges a mouse event only after its next frame, so
    positions that fall behind are skipped and the page sees moves at its
    frame rate. Positions are whole pixels and never repeat, and the curve's
    spread shrinks for short moves.
  - **Long moves** (over 500px, ghost-cursor's threshold) pass the target by
    2–5% of the distance (10–40px), inside the viewport, and come back. No
    published overshoot rate was found, so this part is a heuristic.
  - **`Human::scroll`** sends whole wheel notches of the size Chromium's
    source gives for the identity's platform: 120px on Linux
    (`kWheelScrollAmount`), 100 on Windows (three lines), 40 per slow notch
    on macOS (not checked on a Mac). It scrolls the nearest whole number of
    notches, at least one; before, it sent 3–8 random fractional amounts.
  - **Choices, not published figures:** click pre-press (50–150ms) and hold
    (50–120ms), the gap between wheel notches, the `Fast`/`Slow` factors
    (0.6 and 1.5), the Shift SDs, the 40px target assumed by `Human::move_to`
    and the aim inside the inner 60% of a target.
  - **Cost:** in local runs a human click took about 0.9s to a 120×40 button
    800px away and about 1.7s to a small 30×20 button across the viewport
    (before 0.18.0, roughly 0.3s), and human typing averaged about 220–300ms
    per character plus about 100ms per Shift, about twice as long as before. A
    100-character human fill takes about 25s, close to the 30s default action
    timeout, so raise `timeout_ms` for long human input.
  - `drag_by` and `drag_horizontal_by` approach their start point the same
    way; the held-button part of the drag is unchanged.
- On a page with no pointer position yet, engine human moves start at a random
  point in the viewport, as `Human::move_to` does, instead of near the
  target.
- Input events from every path carry an explicit `buttons` field (`0` when
  none are held); the action engine no longer builds them as JSON literals.

- A `DispatchObserver` is called once per action before its first
  preparation command, and before every primary command as before. Human
  moves send a command per mouse tick, and a durable observer that wrote a
  record for each made a human click take several seconds.

### Internal

- `ActionInput::cleanup` and `Page::release_all_inputs` share one release
  loop; the random-pause helpers are one.

## [0.17.1] - 2026-12-01

Failure injection: Chrome dying, a renderer crashing or swapping, the
connection dropping and an event flood each end in a clear error, quickly.

### Added

- `ErrorCode::TargetCrashed` (`target_crashed`). When a page's renderer
  crashes, its pending commands fail at once and later page commands are
  refused without waiting for the CDP deadline. Before, each one hung until
  the deadline and `goto` could not recover the tab. `goto`, `reload`,
  `back` and `forward` load a new renderer and recover it.
- Browser tests in `tests/integration/failure_injection.rs`: Chrome killed
  mid-wait, a renderer killed (`chrome://kill`) and recovered, a cross-site
  renderer swap, a dropped connection, and an event flood past the
  4096-event buffer while a navigation is pending (it reaches the lag
  recovery in navigation) and while a wait runs.

### Fixed

- An `Element` from before the page committed another document fails with
  `target_stale`. Before, after a crash recovery or a cross-site navigation,
  the new renderer could reuse the old node id, so the handle silently read or
  acted on a different element. Finders re-resolve when a navigation commits
  while they run, and element actions check after resolving their target.
  Raw `LocatorQuery::BackendNode` specs are not checked; eoka-tools' refs
  already compare the document's loader before use.
- Temporary headers no longer block a crashed tab. Chrome gives a crashed
  page's extra headers to its next renderer, so header cleanup on a crashed
  page loads `about:blank` (no request that could carry them), then clears
  them. Before, `goto_with_headers` on a crashed tab left a cleanup failure
  that blocked every later navigation.
- `wait_for_network_idle` works after crash recovery. The monitor used to
  fail permanently on a crash; it now drops the dead document's requests and
  tracks the recovery navigation.

## [0.17.0] - 2026-11-30

One element finder and one wait loop.

### Removed

- **Breaking:** duplicate finders and waits. Replacements:

  | Removed | Use |
  |---|---|
  | `find_by_text_match(text, TextMatch)`, `TextMatch` | `Contains`: `find_by_text`. `Exact`: build `LocatorSpec { query: LocatorQuery::Text { text, exact: true }, frame_id: None, index: None }` directly (`LocatorSpec::text` is always contains) and use it with `page.locator_spec`, which acts on the match but returns no `Element`. `StartsWith`/`EndsWith`: no replacement |
  | `find_all_by_text(text)` | No full replacement. `find_by_text` gives the first match. `page.locator_text(text).nth(i)` reaches the i-th match, but when any interactive element matches, only interactive matches are candidates, so the static matches `find_all_by_text` also returned are unreachable. `Locator` has no count: step `i` until `nth(i).state()` returns `None` |
  | `text_exists(text)` | `find_by_text(text).await.is_ok()` |
  | `find_any(&[..])` / `wait_for_any(&[..], t)` | a selector list (`find("#a, #b")`), or loop over `find`/`wait_for` |
  | `wait_for_url_change(t)` | `wait_for_url_contains`, or `wait_for_expectation(&Expectation::Url { .. }, t)` |

### Changed

- `find`, `find_all`, `exists`, `find_by_text` and the waits resolve through
  the locator engine in eoka's cached isolated world, never the page's own
  world, so a page that patches `querySelectorAll`, `Array.prototype` or
  DOM accessors cannot change their results or observe the calls. `find` and
  `find_by_text` still return the first match and are never ambiguous. The
  document node cache is gone.
- `Element` reads (`text`, `value`, `get_attribute`, `tag_name`,
  `is_enabled`, `is_checked`, `css`) and the pinned-element path behind
  `click`, `is_visible`, `focus` and `scroll_into_view` run in the isolated
  world too. Results for standard DOM are unchanged; a custom element's
  JavaScript-defined `value`/`disabled`/`checked` accessors are not visible
  there. A pinned `LocatorQuery::BackendNode`/`Node` resolves in the
  isolated world of the frame that holds it. Without a `frame_id`, a node of
  a same-process child frame (same-origin, or same-site cross-origin) is
  found in its own frame, and a click on it maps its frame coordinates to the
  page; out-of-process frames still need their `frame_id`.
- An invalid CSS selector passed to `find`, `find_all`, `exists` or a wait
  fails with `invalid_argument` instead of a raw CDP error.
- All waits, including `wait_for_expectation`, share one poll loop: 10/20/50ms
  backoff, one deadline for the whole wait, and a navigation race or lost
  context counts as "not yet". `wait_for_expectation` used to poll every 25ms
  and fail on a navigation race. A pinned `BackendNode`/`Node` target that
  is gone still fails at once with `target_stale`. Signatures, return values
  and timeout messages are unchanged. `wait_for_visible`, `wait_for_hidden`,
  `Element::is_visible` and `Expectation::Visible` use one visibility rule.
- A locator whose isolated world stays stale through its retries returns a
  lost-context CDP error (Chrome's own, or "Execution context was destroyed."
  when only eoka's world token showed it) instead of `Invalid locator query`,
  so navigation-race checks and waits treat it as "not yet".

## [0.16.0] - 2026-11-30

### Changed

- **Breaking:** `Error` is one struct (`code`, `message`, `Detail`, source)
  instead of an enum. Replace variant matches with `e.code()` plus
  `e.detail()`, `e.receipt()`, `e.cause()` or `e.cdp_context()`; build errors
  with `Error::element_not_found`, `invalid_url`, `value_mismatch`,
  `too_large`, `retry_exhausted`, `action` and `chrome_not_found`.
  `Error::code()` returns `ErrorCode`, not `Option`. New codes:
  `element_not_found`, `element_not_visible`, `cdp_error` (Chrome protocol
  errors, page JavaScript exceptions, eoka-internal invariants), `transport`,
  `serialization`, `io`, `patching`, `retry_exhausted`; element errors now
  carry codes outside actions too. `Display` text, `is_retryable` and action
  codes are unchanged. `ErrorCode` implements `FromStr` and `Deserialize`.
- **Breaking:** JavaScript evaluation has two entry points, `Page::eval` and
  `Page::eval_fn`, returning an `Eval` builder that runs when awaited. Its
  options combine: `.frame(Frame::Id | Frame::Selector)`, `.no_await()`,
  `.json(max_bytes)` and `.discard()`. Frame + `no_await` and frame +
  `discard` are new. `discard` overrides `json`, and strict JSON with
  `no_await` (without `discard`) fails with `invalid_argument`.
  `Page::function_expression` is no longer public. `Eval` and `Frame` are
  exported.

  | Old | New |
  |---|---|
  | `evaluate(js)` | `eval(js)` |
  | `evaluate_sync(js)` | `eval(js).no_await()` |
  | `execute(js)` | `eval(js).discard()` |
  | `execute_sync(js)` | `eval(js).no_await().discard()` |
  | `evaluate_in_frame(sel, js)` | `eval(js).frame(Frame::Selector(sel.into()))` |
  | `evaluate_in_frame_id(id, js)` | `eval(js).frame(Frame::Id(id.into()))` |
  | `evaluate_json(js, n)` | `eval(js).json(n)` |
  | `evaluate_json_in_frame_id(id, js, n)` | `eval(js).frame(Frame::Id(id.into())).json(n)` |
  | `evaluate_function(f, &args)` | `eval_fn(f, &args)` |
  | `execute_function(f, &args)` | `eval_fn(f, &args).discard()` |
  | `evaluate_json(&Page::function_expression(f, &args)?, n)` | `eval_fn(f, &args).json(n)` |

### Fixed

- A temporary header restoration, or `clear_extra_headers` recovery, on a
  session Chrome reports gone counts as cleared, so recovery no longer fails
  forever after the original tab closed.

## [0.15.0] - 2026-11-30

### Added

- `Page::action_options()`: this handle's `ActionDefaults` as `ActionOptions`,
  the options its shorthand actions run with.

### Changed

- Schema descriptions of `InputMode` and `ActionOptions::wait_for_target`
  no longer mention removed methods or the dropped 30ms character pause.
  Tool manifests that pin these descriptions need regenerating.

### Removed

Breaking: duplicate shorthands and unused types are gone.

- `Page`: `click_by_text`, `try_click`, `try_click_by_text`, `human_click`,
  `human_type`, `human_click_by_text`, `try_human_click`,
  `try_human_click_by_text`, `human_fill`, `human_hover`,
  `enable_request_capture`, `disable_request_capture`.
- `Locator::human_click`, `Locator::human_hover`.
- `Browser::launch_visible`, `launch_debug`; `StealthConfig::debug` (same
  as `visible`).
- `TryActionCall`, `NetworkWatcher` and `NetworkEvent`. `RequestCapture`
  is the one capture API.

Migration:

- By-text clicks: `page.locator_text(..).click(options)`, or `Action::Click` with
  `LocatorSpec::text(..)`.
- Human clicks: `page.act(Action::Click { target, human: true, double: false }, opts)`
  with `LocatorSpec::css(..)`/`text(..)` or `locator.specification()` as the
  target (`Locator::click` is not human); `element.human_click()` stays.
  `opts` is `page.action_options()` plus an `expect`.
- Human fill/type: `Action::Fill` / `Action::Type` with `input_mode: InputMode::Human`.
  Human hover: `Action::Hover { human: true, .. }`.
- `try_click`: `page.explore(action, ActionOptions { wait_for_target: false,
  ..page.action_options() })`. The old `Ok(false)` is an `Error::Action` whose
  `receipt.dispatch` is `DispatchState::NotSent`.
- `launch_visible`/`launch_debug`: `Browser::launch_with(|c| c.headless = false)`
  or `launch_with_config(StealthConfig::visible())`.
- `enable_request_capture`: `page.capture_requests(..)` enables the Network domain.
  `disable_request_capture`: `page.session().send::<_, serde_json::Value>("Network.disable",
  &json!({}))`, which also drops extra headers.

## [0.14.3] - 2026-11-30

### Changed

- Internal cleanup with no public API change. Config types live in
  `config.rs`. Profile inspection moved out of HTTP discovery into
  `cdp/profile.rs`. Browser fetch is one module. Network capture types moved
  to `network`. Duplicated helpers are now shared: held input, action
  builders, content quads, navigation results, cache identity, CDP target
  calls and the test CDP peer. `run_action` and `perform` are split into
  named steps.
- `fetch_bounded` errors name `max_bytes`. `BoundedFetchRequest` and
  `BoundedFetchResponse` gain a redacting `Debug`.
- The Chrome version cache file is written owner-only and atomically.
- No warning is logged for eoka's own user-agent, timezone and viewport
  overrides.

### Fixed

- CDP proxy command ids no longer race when two commands wrap at once.
- Transport shutdown continues after a poisoned lock instead of failing.

## [0.14.2] - 2026-11-30

### Fixed

- Canvas noise now covers `OffscreenCanvas` (`getImageData`,
  `convertToBlob`) in pages and in dedicated workers. Before, an offscreen
  or worker canvas read back unnoised pixels that contradicted the page's
  canvas.

### Documentation

- `ErrorCode` docs group every code by category and say what to do about
  it; a test keeps the table complete.

### Tests

- A child-setup listener that lags toggles auto-attach to release children
  whose attach it may have missed.

## [0.14.1] - 2026-11-30

### Fixed

- Background tabs run at full speed again (`--disable-renderer-backgrounding`,
  `--disable-background-timer-throttling`,
  `--disable-backgrounding-occluded-windows`, removed in 0.14.0). Stock
  throttling fired a hidden tab's timers about once a second, which stalled
  tabs driven side by side.

## [0.14.0] - 2026-11-30

### Changed (breaking)

- `StealthConfig.mode: Mode` (`Mode::Stealth` by default, or `Mode::Plain`)
  replaces `live_session` and `filter_cdp`. `StealthConfig::live()` and
  browsers eoka did not spawn use `Mode::Plain`.
- `fingerprint_spoofing` (default true) replaces `webgl_spoof`,
  `canvas_spoof` and `audio_spoof`, gating WebGL vendor/renderer, canvas
  noise and audio noise together.
- `proxy: Option<Proxy>` (`Proxy::new(server).with_credentials(user, pass)`)
  replaces `proxy`, `proxy_username` and `proxy_password`; its `Debug`
  redacts credentials, including any in the server URL.

### Removed
- The deprecated `StealthConfig.strip_x_client_data`, and the ignored
  `strip_x_client_data` parameter of `Transport::new_with_options` and
  `Transport::connect_with_options`.
- `RuntimeMode::Ack`; the default `RuntimeMode::Emulate` also serves Browser
  Use's harness.

- Evasion scripts that no longer change anything on supported Chrome
  (current stable and the two majors before it): `WEBDRIVER_EVASION`,
  `CHROME_RUNTIME_EVASION`, `PERMISSIONS_EVASION`, `PLUGINS_EVASION`,
  `HEADLESS_EVASION` and `NAVIGATOR_EXTRA_EVASION`. Their conditions only
  held in legacy headless. The permissions repair also turned a real
  "denied" notification permission on a durable profile into "default".
- Launch switches Chrome no longer has: `--safebrowsing-disable-auto-update`,
  `--disable-client-side-phishing-detection` and the `EnableAutomation`
  feature.

### Changed

- `RuntimeMode::Emulate` is the default for `Browser::serve_cdp`; use
  `RuntimeMode::Forward` for console and exception events.
- The `ActionOptions.timeout_ms` schema description is one line (no literal
  newline in tool schemas).
- A pointer action that times out waiting for an animation frame says so
  ("preparation: waiting for an animation frame (a hidden tab renders
  none)") instead of naming the previous preparation step.
- Background tabs keep stock timer throttling: Chrome no longer launches
  with `--disable-renderer-backgrounding`,
  `--disable-background-timer-throttling` or
  `--disable-backgrounding-occluded-windows`, so a page can no longer tell
  from timer rates that its hidden tab is automated.
- `--disable-dev-shm-usage` is passed only when `/dev/shm` is smaller than
  512 MiB (containers), `--use-mock-keychain` only on macOS.
- Faster on every common step:
  - `goto`, `reload` and history navigation re-check document readiness
    when Chrome reports load progress instead of every 25ms.
  - `wait_for*` re-checks after 10ms, 20ms, then every 50ms (was 100ms).
  - Sequential typing no longer pauses 30ms per character; each character
    still waits for its own CDP round trip and the input check.
  - Pointer actions check target stability over one animation frame
    instead of two.
  - Launch caches Chrome's version per executable (path, size, mtime) in
    memory and in `~/.cache/eoka/chrome-version` instead of running
    `chrome --version` each time, and picks up the DevTools URL as soon as
    Chrome prints it.
  - eoka-owned (temporary) profiles launch with `--no-startup-window`:
    Chrome answers DevTools about 30ms sooner and the first page opens no
    later. Such a browser has no initial blank tab until `new_page`;
    durable and live profiles keep their startup window.
  - Chrome runs with `CDPScreenshotNewSurface`: screenshots render on a
    separate surface, faster and without a viewport resize the page can see.
  - Closing an owned browser notices Chrome's exit sooner.

## [0.13.0] - 2026-11-29

### Added

- `Browser::serve_cdp` (experimental) serves a loopback CDP endpoint for
  Playwright, Puppeteer or Browser Use. Pages those clients open get eoka's
  identity through eoka's own session (fingerprint and evasions), kept after
  the client disconnects. Puppeteer `sourceURL` markers are stripped and
  Playwright's `UtilityScript` is renamed. `RuntimeMode::Emulate` answers
  `Runtime.enable` locally and synthesizes execution-context events, at the
  cost of console and exception events; the default `Forward` passes it to
  Chrome. The endpoint binds to loopback, requires a loopback `Host` and
  refuses browser `Origin` headers, so web pages cannot reach it; local
  processes are trusted, as with Chrome's own debugging port.

### Changed

- Chrome no longer launches with `--disable-ipc-flooding-protection` or
  `--disable-popup-blocking`, both automation tells. Popups a script opens
  without a user gesture are now blocked, as in stock Chrome.
- `navigator.hardwareConcurrency` comes from
  `Emulation.setHardwareConcurrencyOverride`, applied to each page's
  dedicated workers too, instead of a page-only script getter.
- `Function.prototype.toString` is replaced with a plain method instead of a
  Proxy, which a cyclic-`__proto__` check exposed.
- Out-of-process iframes get the page's identity (user agent, timezone, CPU
  count, evasion script); dedicated workers get the CPU count, WorkerNavigator
  values and the WebGL spoof on `OffscreenCanvas`. Previously both reported
  the real values.
- Paused requests are always continued with their original headers; the
  `strip_x_client_data` argument of `Transport::new_with_options` and
  `Transport::connect_with_options` is ignored.

### Deprecated

- `StealthConfig.strip_x_client_data` has no effect and defaults to `false`.
  Chrome adds `X-Client-Data` after Fetch interception sees a request, so the
  header was never removed, and real Chrome sends it anyway. Pages no longer
  enable Fetch interception for it, only for proxy credentials.
  `--disable-field-trial-config` is still passed at launch.

## [0.12.1] - 2026-11-29

### Changed

- Internal cleanup with no API change: shared helpers for poison-tolerant
  locking, Drop-time task spawning and saturating deadlines (`src/util.rs`);
  internal delays are named `Duration` constants; a selected set of stricter
  Clippy lints (casts, pass-by-value, `let … else`, format args) is enforced
  through `[lints.clippy]` in `Cargo.toml`.
- The "Chrome binary not found" message prints the path without Debug quoting.

## [0.12.0] - 2026-11-28

### Breaking

- Modules are private; the root re-exports are the API. `eoka::cdp` keeps the
  raw-protocol escape hatch as a flat list (`Transport`, `Connection`,
  `Session`, `CdpMessage`, `CommandDispatch`, `RequestPause`,
  `EVENT_CHANNEL_CAPACITY`, `auto_connect`, `discover_browser_ws`,
  `discover_pages`, `PageTarget`); `eoka::stealth` re-exports its types and
  keeps `evasions`. Paths like `eoka::cdp::transport::CdpMessage` or
  `eoka::network::RequestCaptureOptions` become `eoka::cdp::CdpMessage` and
  `eoka::RequestCaptureOptions`. `CookiePartitionKey`, `SpeechVoice` and
  `MediaDevicesSpec` are newly nameable. `cdp::transport::launch_chrome` is
  removed.
- `Error::Timeout`, `Launch`, `Navigation`, `InputState`, `Decode` and
  `InvalidScreenshotOptions` are now `Error::Coded` with
  `ErrorCode::Timeout`, `LaunchFailed`, `NavigationFailed`, `InputState`,
  `DecodeFailed` and `InvalidArgument` (`Error::timeout`/`Error::launch`
  build them). `Error::code()` also covers `InvalidUrl`,
  `EvaluationTooLarge` (`result_too_large`) and `ChromeNotFound`. Held-input
  errors, invalid launch configuration (`chrome_path`, `runtime_dir`, sandbox
  flags in `extra_args`), invalid response-capture options and a zero shadow
  click deadline (`invalid_timeout`) are no longer retried; a malformed geo
  lookup reports `decode_failed` instead of `launch_failed`. Shadow clicks and
  `wait_for_network_idle` accept any `Duration`, saturating oversized ones. These errors display as `{code}: {message}`
  (`timeout: …` instead of `Timeout: …`); match on `Error::code()`, not text.
- Timing parameters take `std::time::Duration`: the `Page::wait_for*` family,
  `wait`, `with_retry`, `wait_for_network_idle`, `wait_for_expectation`,
  `ActionCall`/`TryActionCall::timeout` (was `timeout_ms`),
  `ActionDefaults::timeout`, `StealthConfig::cdp_timeout` and the
  `Transport` constructors. `ActionOptions::timeout_ms` and receipt
  timestamps stay integer milliseconds (serialized), with the new
  `MAX_ACTION_TIMEOUT_MS` bound. Wait timeout messages print the `Duration`
  (`within 5s`).
- Items only the crate uses are `pub(crate)`, enforced by
  `#![deny(unreachable_pub)]`.

## [0.11.0] - 2026-11-28

### Breaking

- Errors eoka raises itself carry a stable `ErrorCode` in the new
  `Error::Coded { code, message }` instead of a `code:` prefix inside an
  `Error::Cdp` message. `Error::Action::code` is an `ErrorCode` (it still
  compares equal to its string form, e.g. `code == "history_unavailable"`).
  Codes that used to collapse into `action_failed` (`invalid_timeout`,
  `invalid_expectation`, `actionability_changed`, `ambiguous_destination`,
  `target_stale`, …) are reported as themselves. `Error::code()` and
  `Error::is_retryable()` are new, and `RecordingError` converts into `Error`.
- More of eoka's own failures are `Error::Coded` instead of `Error::Cdp`:
  invalid arguments (frame coordinates, JavaScript argument limits, drag
  offsets, upload paths, viewport sizes, network-idle timeouts, fetch limits)
  are `invalid_argument` and no longer retried; frame mapping, select options
  and a covered iframe owner report `precondition_failed`,
  `target_unavailable` and `actionability_changed`.
- `Error::ValueMismatch` reports character counts instead of the expected and
  actual values, which could be passwords.
- `Error::RetryExhausted` keeps the last error as `source`.
- `Transport::subscribe()` yields `Arc<CdpMessage>` from a 4096-event buffer
  (`EVENT_CHANNEL_CAPACITY`). `Transport::recv_event` and `try_recv_event`
  are removed.
- Commands blocked by `filter_cdp` return an error instead of `{}`, and
  launched browsers now honour `filter_cdp = false`.
- `SessionCookie` gains `partition_key` (and `Default`); the CDP `Cookie` and
  `NetworkSetCookie` types gain the same field.
- `InputMode` gains `Human`.
- Removed `StealthConfig::human_mouse`, `human_typing` and `debug`, which
  never had an effect (use `human_*` calls, `InputMode::Human` and
  `tracing`), `aggressive_cdp_evasion`, and the `CDP_EVASION`,
  `TIMEZONE_EVASION` and `WEBRTC_EVASION` constants.
- `StealthConfig::default().patch_binary` is `false`; see Changed.

### Added

- `Page::capture_requests(RequestCaptureOptions)` returns a page-scoped,
  bounded `RequestCapture` whose request ids work with `get_response_body`.
  `NetworkWatcher::for_session` filters one tab.
- `Locator` gains `double_click`, `hover`, `human_hover`, `type_text`,
  `focus`, `submit` and `scroll_into_view`.
- `InputMode::Human`: a trusted `keydown`/`keyup` pair per character, US-layout
  key and code, at irregular intervals. `human_type` and `human_fill` use it;
  they used to be identical to `type_into` and `fill`.
- `WEBGL_EVASION`, `CANVAS_EVASION` and `AUDIO_EVASION`.
- CI runs on pushes to `main`; Publish runs only after CI passes on the
  commit it publishes.

### Changed

- Binary patching is opt-in. Chrome for Testing and stock Chrome contain none
  of the markers the patcher hid; its only match was the unrelated `cdc_acm`
  constant inside Chrome's code, which it overwrote. When enabled, it rewrites
  only ChromeDriver's `$cdc_`/`$wdc_`/`$chromeDriver` inside non-executable
  sections, refuses binaries it cannot parse, never copies a binary with
  nothing to patch, keeps a verified persistent cache on Linux
  (`~/.cache/eoka/patched-chrome`) and publishes entries atomically.
- Evasions patch interface prototypes with the native name, length,
  `toString`, non-constructibility and receiver checks, and leave APIs that
  Chrome already reports correctly native (`window.chrome`, plugins,
  permissions, `navigator.webdriver`, connection).
- With a proxy configured, Chrome runs with
  `--webrtc-ip-handling-policy=disable_non_proxied_udp`; the script that
  stripped every STUN/TURN server (and broke calls) is removed.
- User `--disable-features`, `--enable-features`, `--disable-blink-features`,
  `--enable-blink-features` and `--blink-settings` in `extra_args` are merged
  with eoka's own; Chrome keeps only the last copy, so a user list used to
  drop `AutomationControlled`. The no-op `IsolateOrigins,site-per-process`
  disable is gone.
- `Browser::new_page` verifies navigation like `Page::goto` instead of
  sleeping 100ms.
- All CDP writes go through one writer task with a priority lane for pongs and
  automatic Fetch replies, so event reading never waits on the socket. A
  stalled socket closes the transport with its reason.
- `find_by_text` and text locators share one matcher, and arguments reach
  page scripts as JSON rather than spliced source.
- Pointer movement, drags and scrolls start from the last real pointer
  position instead of a random point.
- The patcher, `frames.rs` and every browser test binary are split or merged
  for maintainability; all browser tests now build into `tests/integration.rs`.

### Fixed

- Durable profiles kept failing to launch after Chrome updated
  ("configured user agent conflicts with persisted browser identity"). Only an
  explicitly configured user agent must match the stored identity; a detected
  one moves the stored identity to the installed Chrome version.
- Stored identities are written `0600` with a random temporary name.
- macOS identities claim only Apple-silicon (ANGLE Metal) renderers, matching
  their `arm` architecture; ARM Linux identities report `Linux aarch64` and
  `arm`.
- The JavaScript `getTimezoneOffset` shim, wrong in early March and in
  November for US zones, is removed; the native timezone override applies on
  every session.
- `webgl_spoof`, `canvas_spoof` and `audio_spoof` each gate only their own
  surface; turning one off used to do nothing.
- `document.fonts.check` reports fonts the page itself registered.
- `restore_state` restores cookies before loading the saved URL, keeps the
  fingerprint's client hints, writes storage only on the saved origin, and
  merges storage on live sessions. Partitioned (CHIPS) cookies keep their
  partition through capture and restore.
- `Element` handles are pinned to backend node ids; `click_shadow` (and
  anything else that re-requested the document) made every outstanding handle
  fail with "No node with given id found". Element calls release their remote
  objects.
- Locators resolve in one cached isolated world per frame. Top-frame locators
  ran in the page's own world, where a page could watch or sabotage
  `querySelectorAll`/`elementFromPoint`, and framed locators created a new
  world on every 25ms poll.
- `find_by_text` returned the outermost container holding the text (often
  the app root); it now returns the innermost match, like `click_by_text`.
- `try_*` returns `Ok(false)` for every not-dispatched actionability failure
  (moved, covered, stale), not only for missing or hidden targets.
- Fill fails with `ValueMismatch` once a masked, trimmed or truncated value has
  settled, instead of waiting out the deadline.
- Navigation that Chrome aborts (a download, or replaced by another
  navigation) fails at once with `navigation_aborted` instead of waiting for a
  commit that never comes.
- Expectations checked after a click survive the navigation the click caused.
- The destination watcher rescans targets when events lag instead of failing
  an already-dispatched action.
- `with_retry` retries only retryable errors, including action errors where no
  input was sent, and no longer retries invalid URLs or options.
- `new_page` and `new_blank_page` close the tab when setup or navigation fails.
- Per-target state is released when tabs or out-of-process frames are
  destroyed outside eoka, and a failed network-idle monitor is recreated.
- Commands on a detached session fail at once with Chrome's `-32001` error
  instead of waiting for the command timeout.
- Command and automatic-reply ids stay in disjoint, wrapping int32 ranges.
- CDP error `data` is kept, and the command deadline names method and id.
- Clearing extra headers no longer re-enables the Network domain.
- IPv6 DevTools hosts work for discovery; `close()` reaps Chrome on a blocking
  thread.
- Engine pointer events carry `force` like the coordinated input path, so
  `page.click` and `click_at` send the same events.
- Launching Chrome, and probing its version, now retry for up to two seconds
  when Linux reports the executable busy (`ETXTBSY`). A just-written patched
  Chrome copy could stay open for writing in a child that another thread had
  forked, which failed the launch or silently dropped the version probe.
- A drag whose mouse press fails to dispatch no longer leaves the left button
  recorded as held, which made the next press fail with "mouse button is
  already held". Drag input now shares its mouse handling with the coordinated
  input path, which already freed the button.
- `window.outerHeight` is now larger than `innerHeight` in headless launches,
  as in a real browser window. The window is sized to the viewport plus
  Chrome's 87px toolbar area instead of to the viewport itself, so the value
  is native. The headless screen is the smallest common resolution that
  contains the window (1920x1200 for the default 1920x1080 viewport) and the
  window sits at the screen origin. Viewport dimensions are unchanged. (#50)
- Linux identities no longer report a SwiftShader WebGL renderer. They now
  claim a Mesa Intel, AMD or NVIDIA renderer, and identities already stored
  beside a profile with a software renderer are replaced on next launch.
  Rendering still runs in software on hosts without a GPU, so WebGL
  capability or pixel probes can disagree with the claimed GPU, as they
  already can for macOS and Windows identities. (#51)
- The WebGL vendor now always matches the renderer. Windows AMD and Intel
  renderers were paired with the NVIDIA vendor, and macOS Intel renderers with
  the Apple vendor.
- Text lookups and waits now survive a navigation the page starts itself, such
  as a link click, an accepted `beforeunload` or a `location` assignment.
  `find_by_text`, `find_by_text_match` and `wait_for_text` used the old
  document's cached node and reported the destination's text as not found, and
  `find_all_by_text` returned no elements. `wait_for`, `wait_for_any`,
  `wait_for_text`, `wait_for_visible` and `wait_for_hidden` now treat a
  destroyed execution context or navigated target as a missed poll instead of
  failing at once. `find_all_by_text` now returns `DOM.requestNode` errors
  instead of dropping those elements.

- Unused CDP protocol types are removed, and node calls and expectation
  comparisons in the action engine have one definition each.

## [0.10.2] - 2026-11-08

### Fixed

- `Error::Cdp` from a failed command now names that command in `method`.
  Previously it was always `"unknown"`, so actions never retried after an
  execution context was destroyed during preparation.
- Navigation verification no longer fails a successful navigation when a busy
  page outruns the event buffer. After lost events, the main frame's loader
  decides: `Page.navigate` completes once its loader is current, and history
  or reload once a new document has replaced the old one. A lagged
  same-document history navigation still fails as uncertain.
- CDP messages up to 256 MiB (was 64 MiB) are accepted, so large full-page
  screenshots and response bodies no longer close the connection. A larger
  message now reports the limit as the reason the connection closed.
- `Browser::connect_with_config` and launches that reuse a running browser now
  answer proxy challenges with the configured credentials. Previously proxy
  authentication was enabled without credentials and proxied requests hung.
- Live sessions (`StealthConfig::live()`, or an attached browser) no longer
  enable Fetch interception of every request in the user's tabs for
  `X-Client-Data` stripping, which live sessions already skip.

- Reusing a browser on a profile no longer trusts an empty process command
  line, which Linux reports while a process is still starting. The sandbox and
  headless checks treat it as unreadable, so the reuse is refused rather than
  allowed unchecked.

### Changed

- `back()`, `forward()` and `History` with no entry at the requested offset
  fail before dispatch with `history_unavailable`, instead of reporting
  `VerifiedComplete` for a navigation that did not happen.

## [0.10.1] - 2026-11-08

### Fixed

- Clicks, hovers and drags on a target clipped by a scroll container no longer
  wait until timeout. Preparation scrolls the target into view when it is in
  the viewport but does not receive the pointer. Overlays still block dispatch.
- `fill` supports native `date`, `time`, `datetime-local`, `month` and `week`
  inputs, verifies the browser-normalized value, and can clear required fields.
  An invalid value fails with `invalid_input_value` before any change. `type`
  into these inputs or `range`, and `fill`/`type` into other non-text inputs
  such as checkboxes, now fail at once with `unsupported_input` instead of
  waiting until timeout.
- `Element::is_visible`, `wait_for_visible` and `wait_for_hidden` use the action
  engine's visibility rules, so `visibility:hidden` elements, including ones
  hidden by a parent, are no longer reported as visible.

## [0.10.0] - 2026-11-07

### Changed

- **Breaking:** shorthand input methods work without an expectation. `click`,
  `click_by_text`, `human_click`, `human_click_by_text`, `type_into`, `human_type`,
  `type_text`, `press_key`, `select_all`, `copy`, `paste`, `human_drag` and the
  matching `Element` methods now return `ActionCall` instead of being `async fn`
  returning `Result<()>`. Awaiting one yields an `ActionReceipt`: `OutcomeUnknown`
  proves dispatch only, and `.expecting(..)` proves one call. `Page::act` and
  `Locator` remain strict.
- **Breaking:** `try_click`, `try_click_by_text`, `try_human_click` and
  `try_human_click_by_text` return `TryActionCall`.
- **Breaking:** `Page::with_action_options` is replaced by
  `Page::with_action_defaults(ActionDefaults)`, which cannot hold an expectation.

- **Breaking:** `BrowserSession::cookie_header()` is replaced by
  `cookie_header_for(url)`, which only includes cookies that apply to that URL and
  returns `Result`. A URL that can't be parsed safely fails with the new
  `Error::InvalidUrl`.
- `Page::capture_state` works like Playwright's `storageState`: it captures cookies
  for every site in the page's browser context, so a saved state is a credential for
  all of them. Added `Page::all_cookies`.
- `type_text` fails with `Error::InputState` unless an editable element has focus,
  instead of reporting success for text that was lost.

### Security

- `BrowserSession::cookie_header()` sent every cookie in the session regardless
  of domain, path, `Secure` or expiry, so a header built for one site carried
  credentials for all of them.
- `BrowserSession::save` wrote cookies to a file readable by other local users.
  It now writes owner-only (`0600`) on Unix, atomically.
- `Debug` output of `StealthConfig`, `SessionCookie`, `BrowserSession`,
  `BrowserState`, `Action`, `Expectation`, `CapturedRequest`, `NetworkEvent`,
  `ResponseBody`, `BrowserFetchRequest` and `BrowserFetchResponse` printed
  credentials, form values, cookie and header values, bodies or storage contents,
  which could reach logs. These are now omitted, along with most URL queries and
  `extra_args` values. Raw `CdpMessage` events are unchanged.
- `Page::restore_state` deleted every cookie in an attached browser, such as a
  personal Chrome. Live sessions now only add or overwrite the saved cookies.

### Fixed

- Cookie headers percent-encoded values, corrupting them: `tok%3Dabc` became
  `tok%253Dabc`. Values are now exact, and a cookie that cannot be represented
  safely in a header is dropped.
- `Page::restore_state` deleted other sites' cookies, because `capture_state` only
  saved those for the current URL. States saved by earlier versions still hold one
  site's cookies, so restoring one still replaces the whole jar with just those.
- `try_click` and friends failed with `expectation_required` on a default page
  handle, even for a missing element, instead of returning `Ok(false)`.

## [0.9.1] - 2026-11-05

### Fixed

- **Security:** sandbox verification for durable-profile reuse failed open on
  Linux when Chrome rewrites its process title (Chrome for Testing 156 joins
  `/proc/<pid>/cmdline` into one space-separated string). `--no-sandbox` was
  not detected, so a sandboxed launch could borrow an unsandboxed browser. The
  same parsing made headless instances look headed. Rewritten titles are now
  split back into arguments.

## [0.9.0] - 2026-11-04

### Changed

- **Breaking:** `StealthConfig::sandbox` now defaults to `true`, so Eoka no
  longer launches Chrome with `--no-sandbox` unless asked. Environments that
  cannot run Chrome's sandbox (some containers/CI) must set `sandbox = false`
  explicitly; launch fails rather than silently retrying unsandboxed.
- Reusing a running Chrome on a durable profile with `sandbox = true` is now
  allowed when that process's argv is readable and has no sandbox-disabling
  flag (previously any sandboxed reuse was rejected).
- Sandbox-disabling switch detection now normalizes `-`/`/` prefixes and case,
  and also treats `--single-process`, `--no-zygote` and `--in-process-gpu` as
  disabling the sandbox, both for `extra_args` and for reuse verification.

## [0.8.0] - 2026-10-31

### Changed

- **Breaking:** text input is sequential by default, with target checks before
  every character; bulk insertion is explicit.
- **Breaking:** function evaluation rejects non-JSON results (for example
  `{n: NaN}`) instead of letting CDP silently coerce them, with a 1 MiB UTF-8
  result limit and actual exception descriptions.

### Added

- Document-ready, enabled and composite expectations; destination selection and
  destination IDs in action receipts.

### Fixed

- Popup verification keeps checking eligible destinations after the originating
  window closes or a candidate's execution context changes, within the original
  deadline.

## [0.7.3] - 2026-10-18

### Added

- `Page::click_shadow` / `Page::click_shadow_in_frame`: click an element found
  through closed shadow roots in the top frame or any child frame (same-process
  or OOPIF). The selector is searched through CDP's DOM tree, the node's
  frame-local center is mapped to viewport coordinates, and the click uses
  human-like movement. This removes the need to hardcode coordinates for
  widgets such as the interactive Cloudflare Turnstile checkbox.

## [0.7.2] - 2026-10-18

### Fixed

- Stop scrambling `webdriver` in the Chrome binary. Chrome derives the
  `Navigator.prototype.webdriver` accessor name from that literal, so patching
  it in place exposed an `ewdbirevr` property on every reflection sweep. The JS
  evasion already redefines the property; patched copies are re-created via a
  schema-versioned cache key.
- Headless media-query state: launch Chrome with
  `--blink-settings=primaryPointerType=4,availablePointerTypes=4,primaryHoverType=2,availableHoverTypes=2`
  so `(pointer: fine)` / `(hover: hover)` match a desktop browser instead of
  reporting the Xvfb-only `(pointer: none)` / `(hover: none)` pair.
- Linux identities no longer claim `navigator.bluetooth`; stock Linux Chrome
  does not expose it, and the extra property was a reflection-visible platform
  tell.
- `navigator.deviceMemory` and `navigator.bluetooth` are only spoofed in secure
  contexts, matching their `[SecureContext]` exposure, so `http:` pages no
  longer gain properties stock Chrome omits there.
- Spoofed Bluetooth and Permissions status methods are marked as native and
  use method syntax, so `toString()`, `prototype` and `new` probes see
  interface methods rather than script functions.
- Native-consistency repairs in the headless evasion, applied only when
  headless Chrome reports a state stock Chrome cannot: an empty
  `PerformanceObserver.supportedEntryTypes`, a top-level `https:` page with
  `isSecureContext === false`, a leaked `window.sandbox`, or `cookieEnabled`
  false while cookie writes succeed.

## [0.7.1] - 2026-10-14

### Changed

- Cache Cargo downloads and compiled dependencies in CI using a SHA-pinned
  action with job, compiler and dependency/configuration-specific cache keys.
- Combine formatting and Clippy into one check, expand Clippy and `cargo lint`
  to all targets, and remove the redundant Linux build step. Platform, MSRV and
  real-browser test coverage is unchanged.

### Fixed

- Remove stale `DevToolsActivePort` metadata before spawning Chrome with an
  automatically assigned debug port, so caller-owned profiles can reopen after
  close without connecting to the previous process's endpoint. Preserve profile
  data, existing-browser attachment and explicit-port behavior.
- Recover CDP messages containing lone surrogate or truncated Unicode escapes
  in binary POST metadata, JavaScript results, command errors and auth events.
  Fetch interception retains normal session routing and header policy without
  modifying wire bodies; network-idle tracking retains request lifecycle events.
  Well-formed messages retain the strict-parser fast path.
- Fail pending commands, native completion owners and network-idle waits on
  unrecoverable JSON or invalid UTF-8 frames instead of silently dropping them.
  Protocol-failure diagnostics omit payloads and do not make dispatched commands
  safe to replay.
  Terminal reader failure shuts down TCP even when a transport or writer guard
  remains alive; cancelled close and transport drop also shut down independently
  of the writer lock.
- Bound automatic Fetch/auth replies and WebSocket pongs by the CDP timeout,
  including writer-lock admission and socket flushing. A stalled reader now
  fails pending commands rather than stranding native completion owners.
- Apply the configured CDP timeout to WebSocket connection and upgrade setup.
  Discovery HTTP response reads share one five-second deadline, so slow-drip
  headers and bodies cannot keep launch/discovery workers blocked indefinitely.
- Close event and Fetch-route streams on transport shutdown while preserving
  buffered events. Late subscriptions are closed, late pause ownership is
  rejected, and `try_recv_event` no longer waits behind a blocked receiver.
- Cancel Chrome version probes without leaving a detached reader blocked on
  stdout inherited by descendants. Pipe polling preserves the 4096-byte output
  cap and closes the reader on cancellation or expiry. Process regressions cover
  inherited-pipe closure on both exits and capped output from a never-ending
  producer without waiting for process exit.
  Fixture cleanup cancels probes and releases descendants on readiness failure
  or task cancellation, before removing their runtime directory.
- Make transport regressions portable across native macOS and Windows: keep
  socket setup outside virtual-time phases, establish actual write backpressure
  within time/byte bounds, and drain queued frames before requiring termination.

## [0.7.0] - 2026-10-14

### Added

- Explicit executable validation, private per-browser `runtime_dir` placement,
  and `sandbox` launch control without global environment mutation or fallback.
  Sandbox control defaults to false for existing core callers.
- Owned runtime cleanup shared with process ownership across startup failure,
  cancellation, close, disconnect and drop. Close surfaces cleanup errors; drop
  logs best-effort failures and preserves caller profiles and runtime roots.
- CSS viewport and device-scale configuration, `Page::set_viewport` and
  `Page::reset_viewport`, using native CDP emulation for layout and capture.
  Live attachment preserves existing metrics until an explicit change.
- Typed PNG/JPEG/WebP `ScreenshotOptions`, CSS document crops and full-page capture
  through `Page::screenshot_with_options`, preserving viewport DPR as the single
  render scale and serializing capture with viewport changes.
- Target-bound native Chrome MP4 recording with `NativeRecordingOptions`, explicit
  capability/precondition/state errors, bounded streaming reads and cleanup. No
  alternate recorder, FFmpeg runtime requirement, H.264 guarantee or audio promise.
  Recording cleanup on connection teardown preserves other connections' recorders
  and survives teardown-waiter cancellation; explicit target close cancels its recorder.

### Known release limitation

- Chrome 155.0.8059.39 can emit zero MP4 sample durations and duplicate decoding
  timestamps. Reproduced with direct CDP independently of Eoka; the core preserves
  original native bytes rather than normalizing them. Native recording remains
  experimental. The paired Node sidecar separately applies bounded timing
  corrections without transcoding and qualifies finalized timestamps and decoder
  diagnostics; it does not change the core raw-stream contract.

### Changed

- Active-profile reuse rejects explicit executable/runtime/sandbox requirements
  that cannot be applied to an existing process. Legacy reuse remains borrowed.
- Managed patch copies use isolated runtime artifacts and retain Chrome's
  dependency files without modifying the source executable.
- macOS managed bundles own their framework and resource files, reject escaping
  symlinks, and preserve signing entitlements, flags and runtime metadata.
  Ad-hoc signing and strict signature verification must both succeed; cached
  bundles are verified again before reuse, including after a failed patch.
- Caller-owned profile permissions are no longer changed by launch.
- Screen and outer-window dimensions now use native emulation metrics rather
  than fixed JavaScript overrides, keeping viewport changes and resets coherent.
- Screenshot quality/clip/full-page errors now fail locally as
  `Error::InvalidScreenshotOptions`; `screenshot_jpeg` rejects quality above 100
  rather than silently clamping it.
- CDP WebSocket frames now share the existing 64 MiB message limit instead of
  rejecting single-frame responses above 16 MiB. Large screenshots can reach the
  caller's own byte limit or file-output path without prematurely losing transport.
- Native recording transitions await owned task handles directly, eliminating a
  redundant response channel. Read cancellation guards borrow their owner;
  cleanup retains failed stream handles in place and skips completed recorders.
  Cancellation ownership, cleanup bounds and retry semantics are unchanged.
- CDP command envelopes borrow normalized parameters; incoming frames and event
  payloads avoid redundant copies. Fetch routing reserves delivery capacity
  before constructing queued pauses, and response notifications release map locks
  before waking consumers.
- Browser teardown removes a redundant forwarding channel. Startup cleanup
  avoids re-cleaning stopped children and releases startup stderr history after
  connection; rejected recorder admission avoids constructing unused state.
- Recording stream handles use two inline slots rather than a heap collection;
  terminal cleanup shares one identity-checked reservation-release path.
- Native Rust CI now covers macOS ARM64/x64 and Windows x64 alongside Linux,
  including macOS bundle ownership and signature regressions.

### Fixed

- Bound the WebSocket writer lock and close-frame send by the CDP command timeout,
  so a stalled writer cannot indefinitely prevent pending-command and owned-process
  cleanup.
- Reject unsafe Unix patch-cache directories and ancestor paths before mutation,
  without changing existing directory permissions. Cache-parent links cannot
  redirect macOS bundle cleanup into the original application.
- Validate relocated and cached macOS bundle symlink endpoints before patching or
  signing, rejecting links that resolve back into the source or outside the copy.
- Keep Unix-only launch/discovery code within its platform boundaries for Windows
  warnings-as-errors builds. Runtime cleanup regressions compare directory identity
  across aliased temporary paths rather than platform-specific path spelling.
- Update locked `chacha20` to 0.10.2 instead of the yanked 0.10.1, including the
  upstream RNG SSE2-backend compatibility fix while retaining Rust 1.85 support.

## [0.5.15] - 2026-10-10

### Added

- Native download watching for owned browsers, with exclusive configuration,
  typed progress events, popup ancestry, cancellation, and bounded restoration.
- Attachment navigation that accepts Chrome's native download handoff.
- Bounded credentialed text fetches with byte limits, headers-only inspection,
  binary-body omission, and stream cancellation at the limit.

## [0.5.9] - 2026-09-12

### Changed

- Separate geo lookup, response parsing, and language defaults from browser
  lifecycle handling. Preserve endpoint order, fallback behavior, and profile
  identity updates.

## [0.5.8] - 2026-08-29

### Changed

- **`Fingerprint` is now the single source of platform truth.** All
  emulated-machine data lives on the fingerprint and is persisted with durable
  profiles: `voices` (`SpeechVoice` list, platform-correct and stable per
  identity) and `media_devices` (`MediaDevicesSpec` — counts typed to the
  claimed OS, e.g. Linux desktops usually have no webcam). Evasion scripts are
  now dumb templates: placeholder values are filled from one list and must all
  come from the fingerprint (guarded by `test_placeholders_are_filled`).
- Derived platform values are methods, not ad-hoc logic: `ch_architecture()`
  replaces the "Apple M" renderer string-matching hack in client hints, and
  `ui_chrome_height()` gives per-OS taskbar/menu-bar heights for
  `screen.availHeight` (previously a hardcoded Windows 40px).
- Fake media-device IDs are generated from the identity's noise seed in Rust,
  stable per profile and distinct across profiles; the JS no longer derives
  them.
- **Breaking:** persisted identities missing the new fields no longer load —
  profiles created before this change must be deleted (durable-profile
  directories under `~/.local/state/eoka/profiles`).
- **Fixed:** the `Accept-Language` client-hint header is now derived from
  `navigator.languages` (Chrome's q-value ordering) instead of hardcoded
  `en-US,en;q=0.9` — geo-aligned identities no longer leak a header/JS
  language mismatch.
- Deleted dead code: unused `Fetch.continueRequest` / `Fetch.fulfillRequest` /
  `Fetch.failRequest` / `Fetch.disable` session wrappers and their CDP types
  (the transport auto-responder handles interception directly).

### Fixed

- **Timezone split-brain** (verified against stock Chrome): the JS shim made
  `Intl` and `getTimezoneOffset()` claim the fingerprint timezone while
  `Date.toString()`/`getHours()` still reported the host timezone — an
  inconsistent pair any page can compare. Sessions now apply native
  `Emulation.setTimezoneOverride` so the entire `Date`/`Intl` surface agrees.
- **Impossible `prefers-reduced-motion` state**: the `matchMedia` wrapper
  returned `matches: false` for both `reduce` and `no-preference` (one must
  always match), and returned a non-`MediaQueryList` object. The wrapper is
  removed; stock headless/new already reports the correct pair.
- **`window.chrome` didn't match stock Chrome**: eoka injected a `runtime`
  object that plain Chrome doesn't expose to pages (it's extension-only) and
  is now verified against stock Chrome 152: keys are exactly
  `["loadTimes", "csi", "app"]`.
- **`navigator.deviceMemory` could report 16 or 32** — impossible values;
  Chrome caps the report at 8. Buckets are now 4/8.
- **macOS speech voices on non-macOS identities**: `speechSynthesis`
  fallback voices are now platform-aware (macOS/Windows lists; Linux passes
  through, matching stock Linux Chrome's zero voices).
- **Cross-session linkable media devices**: fake `enumerateDevices`
  group/device IDs were one eoka-wide constant; they are now derived from the
  per-fingerprint noise seed.
- **Canvas hook inconsistency**: `toDataURL`/`toBlob` were noised but plain
  `getImageData` reads weren't, so a page comparing both could flag the
  canvas. `getImageData` now applies the identical LSB noise.
- `Intl.DateTimeFormat` no longer mutates the caller's options object.
- **Profile directories were world-readable**: spawned profiles and CLI
  profile clones (containing the cookie store) now get 0700 permissions.

### Added

- **Font identity**: `Fingerprint.fonts` — a platform-typical system font set
  (Windows Segoe UI family, macOS Helvetica family, Linux DejaVu/Liberation
  family, with per-identity variation on Linux). The new `document.fonts.check`
  spoof resolves only claimed fonts plus CSS generic families, so font
  enumeration reports the claimed OS instead of the host. Measurement-based
  font probing (canvas `measureText`) is NOT covered.
- **Keyboard layout**: `Fingerprint::keyboard_map_json()` — US ANSI
  `KeyboardLayoutMap` for Windows/macOS identities (matching their en-US
  locale); Linux passes through untouched (no fabrication where stock Chrome
  exposes the real host layout).
- **`StealthConfig.strip_x_client_data`** (default `true`). Chrome sends an
  `X-Client-Data` request header with field-trial variation IDs to Google-owned
  properties; a fresh automation profile has a distinctive (often empty) set
  that server-side bot scoring reads before any JavaScript runs. Eoka now
  launches Chrome with `--disable-field-trial-config` and strips the header
  from every request via CDP `Fetch` interception (auto-continued in the
  transport reader). Also fixes a latent transport bug: auto-responder CDP
  command IDs above `i64::MAX` are silently dropped by DevTools, which would
  have stalled any request paused by interception (and any `Fetch.authRequired`
  flow).
- **`StealthConfig.geo_align`** (default `false`). Resolves timezone and
  `navigator.languages` from the browser's apparent public IP (ipwho.is, with a
  Cloudflare-trace country fallback) via a one-shot navigation before the first
  real page, keeping `Date`/`Intl`, `Accept-Language`, and the fingerprint
  consistent with IP geolocation instead of a random timezone.

## [0.5.0] - 2026-07-06

A refactor release: smaller, more reusable public API and a modern async
transport. See the migration notes below.

### Changed

#### Breaking

- **`Element` is now owned, not borrowed.** `Element<'a>` → `Element`; it holds a
  cheap clone of its `Page`, so elements are `Send + 'static` — you can store
  them, return them, and use them across `.await`/navigation. `Page` and
  `Session` gained `Clone`.
- **CDP internals are no longer public API.** The ~90 hand-written `cdp::types`
  structs and the typed `Session`/`Connection` methods are now `pub(crate)`, so
  adding a CDP field is no longer a breaking change. The deliberate low-level
  escape hatch remains public: `Session::{session_id, target_id, transport,
  send}`, `Connection::transport`, `Transport`, and `cdp::discover::*`.
- **Cookies use the domain `SessionCookie`.** `Page::cookies() ->
  Vec<SessionCookie>`, `Page::set_cookies_bulk(Vec<SessionCookie>)`, and
  `BrowserSession::new(Vec<SessionCookie>)` (previously exposed the internal cdp
  `Cookie`/`NetworkSetCookie`).
- **Transport constructors are `async`** (`Transport::new`/`new_with_options`/
  `connect`/`connect_with_options`) — the WebSocket connect is awaited.
- **`Error` changes:** `Error::CdpSimple(String)` removed; `Error::Cdp` now has
  `method: Option<String>` and `code: Option<i64>` (use `Error::cdp(...)` or the
  new `Error::cdp_msg(...)`). `Error` is `#[non_exhaustive]` — match with a `_`
  arm. `Error` now implements `Clone`.
- Removed the unused `full_evasion_script` public function.

#### Transport rewrite

- The hand-rolled RFC-6455 WebSocket layer was replaced with
  `tokio-tungstenite` (no TLS); the blocking `std::thread` reader is now an
  async task. Events moved from a lossy 256-slot `mpsc` to a multi-consumer
  `tokio::sync::broadcast` (new `Transport::subscribe()`); `recv_event` no
  longer silently drops events. `transport.rs` shrank 843 → 597 lines.
  New deps: `tokio-tungstenite`, `futures-util` (tokio `net`/`io-util`/`rt`).

### Fixed

- **`find_chrome` now locates non-stable Chrome channels** (Beta/Dev): it
  resolves the real ELF sibling of a channel wrapper script, instead of only
  hardcoding the stable `/opt/google/chrome` path.
- `find_by_text`/`find_all_by_text` prime `DOM.getDocument` before
  `DOM.requestNode` (previously returned 0 on an unpopulated node-id space).

### Internal

- Split `page.rs` (1815 lines) into `page.rs` + `element.rs` + `keyboard.rs`.
- Every public item is now documented (`#![deny(missing_docs)]`).

## [0.4.0] - 2026-07-06

### Fixed

#### Transport
- Reassemble fragmented WebSocket frames (previously dropped, hanging the request)
- A mid-frame read timeout is now fatal instead of silently desyncing the stream
- Kill and reap Chrome on failed launch/handshake and DevTools-URL timeout so a partial launch can't orphan a process
- `Error` Display now surfaces the underlying io cause

#### Stealth
- A single `Fingerprint` now drives the UA, `Sec-CH-UA*` client-hint metadata, `navigator.platform`, WebGL and the injected script — previously hardcoded values contradicted the UA (e.g. `MacIntel` on a Windows UA)
- Added `Function.prototype.toString` native masking; stable `navigator.plugins` reference; deterministic canvas/audio noise
- Removed the `__eoka_pending_requests` page beacon and the page-breaking `Image` naturalHeight hack

#### Binary patcher
- Resolve the real ELF next to a channel wrapper — **fixes Chrome Beta/Dev, which `find_chrome` could not locate at all**
- Stable content-addressed cache (no ~400MB re-copy/re-patch per launch); verification excludes non-rewritten patterns

#### Cookies
- Percent-encode CR/LF and sanitize cookie names (closes a header-injection hole)
- Host-only cookies no longer leak to subdomains (RFC 6265)

#### Page / network capture
- Cache the document node so `find()` no longer invalidates previously-returned element handles
- `goto` waits for load; `wait_for_hidden` handles `display:none`; `\0` escapes as `\x00`
- Retain completed requests, keep the original entry across redirects, non-blocking event emit, O(1) eviction

### Added
- `Session::set_user_agent_full` with client-hint metadata
- `BoxModel::try_center` (fallible center)
- 44 regression/unit tests

### Changed

#### Behavior
- `Element::center` now errors (`ElementNotVisible`) instead of returning `(0.0, 0.0)` and clicking the viewport corner

#### Deprecated
- `BoxModel::center` — use `try_center`

---

## [0.2.1] - 2025-01-26

### Fixed

#### Race Conditions
- `find_by_text_match` and `find_all_by_text` now use unique marker IDs to prevent race conditions between concurrent calls

#### Security
- Added comprehensive JavaScript string escaping (handles `\`, `'`, `"`, `` ` ``, `\n`, `\r`, `${}`)
- `evaluate_in_frame` now uses `Function` constructor instead of `eval()` (CSP-safe)

#### Code Quality
- Extracted `handle_try_result` helper to reduce duplication in try-click methods
- Element inspection methods now use `eval_on_element` helper with focus restoration
- `Element::text()` no longer changes focus as a side effect

#### Bug Fixes
- `bounding_box()` now correctly handles rotated/transformed elements using min/max of quad points
- `debug_screenshot()` now respects `StealthConfig::debug_dir`
- `find_all_by_text` now always cleans up markers, even on errors

### Changed

#### Breaking Changes
- `Element::is_visible()` now returns `Result<bool>` instead of `bool` to distinguish between "not visible" and "network error"
- `PageState` counts (`input_count`, `button_count`, etc.) changed from `i32` to `u32`

#### API Changes
- Added `#[must_use]` attributes to `try_click*`, `exists`, `text_exists`, `is_visible`
- Removed non-functional `find_in_frame` method (use `evaluate_in_frame` instead)

---

## [0.2.0] - 2025-01-26

### Added

#### Text-Based Element Finding
- `find_by_text(text)` - Find element by text content (prioritizes interactive elements)
- `find_by_text_match(text, TextMatch)` - Find with matching strategy (Exact, Contains, StartsWith, EndsWith)
- `find_all_by_text(text)` - Find all elements matching text
- `text_exists(text)` - Check if text exists without error
- `TextMatch` enum for flexible text matching strategies

#### Selector Fallback Chains
- `find_any(&[selectors])` - Try multiple selectors, return first match
- `wait_for_any(&[selectors], timeout)` - Wait for any selector to appear
- `wait_for_any_visible(&[selectors], timeout)` - Wait for any selector to be visible

#### Click Improvements
- `click_by_text(text)` - Click element by visible text
- `human_click_by_text(text)` - Human-like click by text
- `try_click(selector)` - Returns `Ok(false)` instead of error when not found/visible
- `try_click_by_text(text)` - Try-click by text
- `try_human_click(selector)` - Try human-click
- `try_human_click_by_text(text)` - Try human-click by text

#### Form Filling
- `fill(selector, value)` - Clear field and type value
- `human_fill(selector, value)` - Human-like clear and type

#### Wait Helpers
- `wait_for_visible(selector, timeout)` - Wait for element to be rendered and clickable
- `wait_for_text(text, timeout)` - Wait for text to appear
- `wait_for_text_hidden(text, timeout)` - Wait for text to disappear
- `wait_for_url_contains(pattern, timeout)` - Wait for URL pattern
- `wait_for_url_change(timeout)` - Wait for any URL change
- `wait_for_network_idle(idle_ms, timeout)` - Wait for no pending fetch/XHR requests

#### Element Inspection
- `Element::is_visible()` - Check if element has computable box model
- `Element::bounding_box()` - Get element's bounding box
- `Element::get_attribute(name)` - Get attribute value
- `Element::tag_name()` - Get tag name (div, a, button, etc.)
- `Element::is_enabled()` - Check if not disabled
- `Element::is_checked()` - Check checkbox/radio state
- `Element::value()` - Get input value
- `Element::css(property)` - Get computed CSS property
- `Element::scroll_into_view()` - Scroll element into viewport

#### Frame/Iframe Support
- `frames()` - List all frames on page
- `evaluate_in_frame(frame_selector, js)` - Execute JS inside iframe
- `FrameInfo` struct with id, url, name

#### Retry Operations
- `with_retry(attempts, delay_ms, operation)` - Retry flaky operations

#### Debug Helpers
- `debug_screenshot(prefix)` - Save timestamped screenshot
- `debug_state()` - Get `PageState` with element counts
- `PageState` struct with url, title, input/button/link/form counts
- `BoundingBox` struct with x, y, width, height

#### Configuration
- `StealthConfig::debug` - Enable debug mode
- `StealthConfig::debug_dir` - Directory for debug screenshots
- `StealthConfig::debug()` - Preset for debug configuration

### Improved

#### Better Error Messages
- `ElementNotVisible` - "exists in DOM but not rendered" (replaces cryptic CDP errors)
- `ElementNotInteractive` - Element cannot be interacted with
- `RetryExhausted` - After N retry attempts
- `FrameNotFound` - Frame/iframe not found
- `Error::is_not_visible()` - Check if error is visibility-related
- `Error::clarify(selector)` - Convert CDP errors to friendly messages

#### Text Matching
- `find_by_text()` now prioritizes interactive elements (a, button, input) over static elements
- Two-pass search: interactive elements first, then static elements

#### Try-Click Methods
- Now catch both `ElementNotFound` AND CDP box model errors
- Return `Ok(false)` for invisible elements instead of error

### Documentation
- Comprehensive README with real-world login example
- Full API reference for all new methods
- Recipes section for common patterns
- Error handling documentation

---

## [0.1.0] - 2025-01-26

### Added

- Initial release of eoka stealth browser automation library
- Custom CDP transport with built-in command filtering (blocks detectable commands like `Runtime.enable`)
- 15 JavaScript evasion scripts:
  - WebDriver property interception via Proxy
  - Navigator plugins/mimeTypes spoofing
  - Chrome runtime properties
  - Permissions API consistency fixes
  - Battery API on Navigator.prototype
  - WebGL vendor/renderer masking
  - Canvas noise injection
  - Audio fingerprint protection
  - iframe contentWindow fixes
  - Broken image dimension hiding
  - CDP property cleanup
  - WebRTC IP leak prevention
  - Speech synthesis voices spoofing
  - Media devices enumeration
  - Bluetooth API presence
- Human simulation with Bezier curve mouse movements and variable typing delays
- Chrome binary patching to remove automation strings (`$cdc_`, `webdriver`)
- Fingerprint generation (realistic User-Agent, screen dimensions)
- HTTP request capture via CDP Network domain with event streaming (`NetworkWatcher`)
- Screenshot capture with optional annotations (`annotate` feature)
- Session/cookie export for persistence
- GitHub Actions CI workflow (test, clippy, fmt, docs)
- 15 integration tests for CDP commands (browser launch, navigation, screenshots, etc.)

### Features

- `default` - Core functionality
- `annotate` - Screenshot annotations with numbered boxes on interactive elements

### Detection Test Results

- bot.sannysoft.com: All tests pass (including WebDriver New)
- arh.antoinevastel.com/bots/areyouheadless: Not detected
- bot-detector.rebrowser.net: 6/6 tests pass
- browserleaks.com: Clean fingerprint
