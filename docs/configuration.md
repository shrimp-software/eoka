# Configuration and launch

Part of the [eoka](../README.md) guide. Snippets assume `use eoka::*;` and an async context returning `eoka::Result`.

- [Config](#config)
- [Managed launch and ownership](#managed-launch-and-ownership)
- [Cargo features](#cargo-features)

## Config

Most code does not need to construct a config. `Browser::launch()` starts with
stealth defaults in headless mode. For a window, set
`config.launch.headless = false` or use `BrowserConfig::visible()`.

For small tweaks, change the default config inline:

```rust
let browser = Browser::launch_with(|config| {
    config.launch.headless = false;
    config.proxy = Some(
        eoka::Proxy::new("http://127.0.0.1:8080").with_credentials("user", "pass"),
    );
    if let Some(stealth) = config.stealth_mut() {
        stealth.timezone = eoka::Timezone::Fixed("Europe/Berlin".into());
    }
}).await?;
```

`BrowserConfig` groups its settings by what they act on:

| Field | Type | What it sets |
|---|---|---|
| `mode` | `Mode` | `Mode::Stealth(Stealth)` (default) or `Mode::Plain` |
| `launch` | `LaunchOptions` | how a launch starts Chrome: `headless`, `chrome_path`, `runtime_dir`, `sandbox`, `profile`, `extra_args`, `patch_binary`; ignored when connecting |
| `viewport` | `Viewport` | `width`, `height`, `device_scale_factor` |
| `proxy` | `Option<Proxy>` | proxy server and credentials for the whole browser (contexts can have their own; see [Browser](browser.md#proxies-per-context-rotation-and-geo-identity)) |
| `cdp_timeout` | `Duration` | CDP command and connection timeout (a page that also ignores a liveness probe fails sooner, with `unresponsive`) |
| `ignore_cert_errors` | `bool` | ignore TLS errors from each page's creation |

`Mode::Stealth` gives every page a fingerprint, the evasion scripts and the
configured viewport, and filters detectable CDP commands. Its `Stealth`
settings exist only in that mode, so a plain session cannot carry them:

- `fingerprint_spoofing` (default true) reports the identity's WebGL
  vendor/renderer in place of a software rasterizer (SwiftShader, llvmpipe)
  or a GPU the claimed platform could not have. A real GPU that fits the
  platform is reported as is, so its name agrees with its limits and pixels.
- `fingerprint_noise` (default false) adds per-identity canvas and audio
  noise; detectors such as CreepJS catch it, so it is opt-in.
- `user_agent` pins the identity's user agent, which must be desktop
  Chrome's; the identity claims its platform. Without it the identity claims
  the running Chrome's version on the host's platform, and cores, memory and
  client-hint brands are Chrome's own.
- `timezone` is a `Timezone`: `Host` (default: the host's own zone, from `TZ`
  or `/etc/localtime`, when it names a region, else a US zone chosen from the
  machine id, the same on every launch; behind a `config.proxy` without a
  country it aligns with the proxy's IP as `GeoAligned` does),
  `Fixed("Europe/Berlin")`, or `GeoAligned`, which aligns the timezone,
  `navigator.languages`, the `Intl` locale and geolocation with the browser's
  apparent public IP through a one-shot lookup before the first real
  navigation (launch or connect). Unless it is `Fixed`, a `config.proxy` with
  a `country` (`Proxy::with_country`) sets the same from that country without
  the lookup.

`Mode::Plain` (`BrowserConfig::plain()`) has none of these: no fingerprint,
evasions or viewport override, and full CDP access. It is the default of
`Browser::connect` and the mode of any Chrome eoka did not spawn.

A launch with `config.proxy` keeps WebRTC to proxied transports
(`--webrtc-ip-handling-policy=disable_non_proxied_udp`), since STUN from the
host would reveal its IP. The policy is browser-wide, so a context proxy on a
launch without one is refused unless `LaunchOptions::extra_args` sets it
(`--webrtc-ip-handling-policy=disable_non_proxied_udp`). The screen keeps room for the platform's panel (GNOME's top
bar, the Windows taskbar, the macOS menu bar), and on the host's own platform
the reported GPU is chosen once per machine.

Proxy credentials answer only explicit proxy challenges. `X-Client-Data` is
left as Chrome sends it, like a real install; `--disable-field-trial-config`
keeps Chromium's test-only variations out of it.

`LaunchOptions::profile` is a `Profile`: `Profile::Ephemeral` (default, a fresh
profile deleted on close) or `Profile::Durable { user_data_dir, profile }`,
kept across launches with its fingerprint identity. `Profile::durable(dir)`
uses Chrome's default profile; `profile: Some("Profile 1".into())` picks a
named one.

Printing is off in an ephemeral profile, for the page and for a person at the
window: headed, `window.print()` would hold the page until somebody answers the
print preview. `Page.printToPDF` (sent through `Session::send`) still works.
eoka does not change the preferences of a durable profile, so there
`window.print()` still opens the preview. To turn it off, close Chrome and set
`"printing": {"enabled": false}` in the profile's `Preferences` file.

## Fonts

Pages measure which fonts render, and whether emoji draw as boxes. A
container or server image usually has a handful of fonts and no colour
emoji, which no desktop lacks, so a Linux launch warns (once) when the host
has fewer than 20 font families or no emoji font. On Debian or Ubuntu:

```bash
apt-get install -y fonts-noto-core fonts-noto-color-emoji fonts-liberation2 \
  fonts-dejavu-core fonts-ubuntu fonts-crosextra-carlito fonts-crosextra-caladea
```

On Fedora: `dnf install google-noto-sans-fonts google-noto-color-emoji-fonts
liberation-fonts dejavu-sans-fonts`.

## Managed launch and ownership

`launch.chrome_path` selects an absolute, readable executable. A missing, non-executable,
or relative explicit path fails without discovering another browser. On Linux an
installed wrapper script resolves to its associated ELF binary, never to an
unrelated browser.

Binary patching is opt-in (`LaunchOptions::patch_binary`), so only a launch can
ask for it, and it always starts its own Chrome (a durable profile's running
Chrome is not borrowed). Stock Chrome and Chrome for
Testing contain no automation markers, so the default launches them unchanged.
When enabled, the patcher rewrites only ChromeDriver's `$cdc_`, `$wdc_` and
`$chromeDriver` inside non-executable sections, refuses binaries it cannot parse,
and uses the original binary when there is nothing to patch. A patched copy keeps
its companion libraries/resources; the source installation is not modified. On
Linux copies are cached, verified and published atomically under
`~/.cache/eoka/patched-chrome`; elsewhere they live in the launch's runtime
directory.

`launch.runtime_dir` selects an absolute writable parent directory. Each owned launch
creates a unique child there (0700 on Unix) containing its ephemeral profile,
patch artifacts, Chrome temporary files and (on Linux) crash dumps; with an ephemeral
profile, downloads no `DownloadWatch` asked for land there too, not in the
user's Downloads folder. `TMPDIR`, `TMP`, `TEMP` and, on Linux, `BREAKPAD_DUMP_LOCATION`
(unless the caller set it) are set only on child commands, never on the
calling process. A headless Chrome on Linux also gets a `PATH` that starts with a
small `xdg-settings` from this directory: it makes Chrome ignore links to other
apps (`tel:`, `zoommtg:`), which it would ask about in a dialog nobody can
answer. An explicit runtime root does not depend on the default
temporary directory. The caller's root and any durable profile directory are
preserved, including existing profile permissions. Closing or dropping the
browser removes the child; one left by a process that was killed is removed
by the next launch under the same root.

On Unix, patch-cache directories must belong to the effective user and grant no
group/other permissions (new directories use 0700). Their canonical ancestors
must belong to that user or root; group/other-writable ancestors require sticky
protection, as with `/tmp`. Unsafe existing directories or links are rejected
without changing permissions. Choose a trusted `runtime_dir` or temporary root.
macOS bundle links are checked after relocation and before cached reuse so they
cannot reach outside the owned copy.

```rust
let browser = Browser::launch_with(|config| {
    config.launch.chrome_path = Some("/opt/chrome-for-testing/chrome".into());
    config.launch.runtime_dir = Some("/var/lib/my-app/browser-runtime".into());
    config.launch.sandbox = true;
}).await?;
assert!(browser.owns_process());
println!("{}", browser.version().await?); // actual CDP browser product
browser.close().await?;
```

Chrome's sandbox is enabled by default (`launch.sandbox: true`). An unsupported
environment (some containers and CI runners) returns the launch error without
retrying unsandboxed; set `sandbox: false` explicitly there, or set
`EOKA_NO_SANDBOX=1` (any value but `0` or `false`) to make `false` the default,
as in containers that run as root. Sandbox-control
switches in `extra_args` are rejected: use the boolean rather than conflicting
arguments. Existing-profile reuse cannot apply new launch policy, so an active
profile rejects explicit executable/runtime paths, and with `sandbox: true` it
is borrowed only when the running process's argv is readable and has no
sandbox-disabling flag. Borrowed reuse does not modify existing tabs.

`Browser::close` terminates owned Chrome and reports runtime cleanup failures.
`Browser::disconnect` does not send `Browser.close`, but still terminates an owned
process; it preserves Chrome only for borrowed handles. Drop and startup
cancellation perform best-effort owned cleanup, logging failures. Page handles
do not prevent a dropped owned Browser from terminating its process. Borrowed
browser processes and caller profiles are never deleted by this cleanup.

The eoka-tools sidecar's caller-loss cleanup relies on stdin EOF/broken-pipe
detection while the sidecar is still running. Direct SIGKILL of the sidecar or a
process embedding this crate cannot execute destructors: it cannot guarantee
Chrome or runtime cleanup. These are not portable parent-death OS guarantees.

For reusable presets or advanced setup, start from a `BrowserConfig` and set
its fields, then pass it to `Browser::launch().config(..)` (or `BrowserPool::new`;
`Browser::connect(..)` has its own setters, since launch options do not apply). The config types are
`#[non_exhaustive]`, so new settings are not breaking changes and struct
literals are not allowed outside eoka:

```rust
let mut config = BrowserConfig::visible(); // headless: false
config.viewport = Viewport::new(1366, 768);
config.launch.profile = Profile::durable("/var/lib/my-app/profile");
if let Some(stealth) = config.stealth_mut() {
    stealth.timezone = eoka::Timezone::Fixed("Europe/Berlin".into());
}

let browser = Browser::launch().config(config).await?;
```

## Cargo features

Three subsystems are on by default and can be left out:

| Feature | Enables |
|---|---|
| `patcher` | Binary patching: `LaunchOptions::patch_binary` and `eoka::stealth::ChromePatcher` (pulls in `aho-corasick` and `memmap2`) |
| `cdp-proxy` | `Browser::serve_cdp` and `eoka::cdp::{CdpProxy, CdpProxyOptions, ProxyMode, RuntimeMode}` |
| `recording` | Native recording: `Page::start_recording`, `NativeRecording`, `NativeRecordingOptions`, `RecordingChunk` |

```toml
eoka = { version = "0.27", default-features = false, features = ["recording"] }
```

With a feature off its API is not compiled. `LaunchOptions::patch_binary` stays (so
configs keep building), but a launch that sets it without `patcher` fails with
a `launch` error before Chrome starts rather than run an unpatched binary.
The opt-in `schema` feature adds `schemars::JsonSchema` to the action types,
and `test-util` exposes unsupported error and receipt fixtures
(`eoka::testing`) for downstream tests.
