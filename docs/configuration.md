# Configuration and launch

Part of the [eoka](../README.md) guide. Snippets assume `use eoka::*;` and an async context returning `eoka::Result`.

- [Config](#config)
- [Managed launch and ownership](#managed-launch-and-ownership)

## Config

Most code does not need to construct a config. `Browser::launch()` starts with
stealth defaults in headless mode. For a window, set `config.headless = false`
or use `StealthConfig::visible()`.

For small tweaks, mutate the default config inline:

```rust
let browser = Browser::launch_with(|config| {
    config.headless = false;
    config.proxy = Some(
        eoka::Proxy::new("http://127.0.0.1:8080").with_credentials("user", "pass"),
    );
}).await?;
```

`mode` is `Mode::Stealth` (fingerprint, evasions, CDP command filter) or
`Mode::Plain` (none of these; used for a Chrome eoka did not spawn).
`fingerprint_spoofing` (default true) reports the identity's WebGL
vendor/renderer. `fingerprint_noise` (default false) adds per-identity canvas
and audio noise; detectors such as CreepJS catch it, so it is opt-in. Proxy credentials answer only explicit proxy challenges.

Server-side reputation signals (see `StealthConfig`):

- `X-Client-Data` is left as Chrome sends it, like a real install;
  `--disable-field-trial-config` keeps Chromium's test-only variations out of it.
- `geo_align: false` — opt-in. Aligns timezone and `navigator.languages` with
  the browser's apparent public IP via a one-shot lookup before the first real
  navigation. Ignored when `timezone` is set explicitly.

## Managed launch and ownership

`chrome_path` selects an absolute, readable executable. A missing, non-executable,
or relative explicit path fails without discovering another browser. On Linux an
installed wrapper script resolves to its associated ELF binary, never to an
unrelated browser.

Binary patching is opt-in (`patch_binary: true`). Stock Chrome and Chrome for
Testing contain no automation markers, so the default launches them unchanged.
When enabled, the patcher rewrites only ChromeDriver's `$cdc_`, `$wdc_` and
`$chromeDriver` inside non-executable sections, refuses binaries it cannot parse,
and uses the original binary when there is nothing to patch. A patched copy keeps
its companion libraries/resources; the source installation is not modified. On
Linux copies are cached, verified and published atomically under
`~/.cache/eoka/patched-chrome`; elsewhere they live in the launch's runtime
directory.

`runtime_dir` selects an absolute writable parent directory. Each owned launch
creates a unique child there (0700 on Unix) containing its ephemeral profile,
patch artifacts, and Chrome temporary files. `TMPDIR`, `TMP`, and `TEMP` are set
only on child commands, never on the calling process. An explicit runtime root
does not depend on the default temporary directory. The caller's root and any
explicit `user_data_dir` are preserved, including existing profile permissions.

On Unix, patch-cache directories must belong to the effective user and grant no
group/other permissions (new directories use 0700). Their canonical ancestors
must belong to that user or root; group/other-writable ancestors require sticky
protection, as with `/tmp`. Unsafe existing directories or links are rejected
without changing permissions. Choose a trusted `runtime_dir` or temporary root.
macOS bundle links are checked after relocation and before cached reuse so they
cannot reach outside the owned copy.

```rust
let browser = Browser::launch_with(|config| {
    config.chrome_path = Some("/opt/chrome-for-testing/chrome".into());
    config.runtime_dir = Some("/var/lib/my-app/browser-runtime".into());
    config.sandbox = true;
}).await?;
assert!(browser.owns_process());
println!("{}", browser.version().await?); // actual CDP browser product
browser.close().await?;
```

Chrome's sandbox is enabled by default (`sandbox: true`). An unsupported
environment (some containers and CI runners) returns the launch error without
retrying unsandboxed; set `sandbox: false` explicitly there. Sandbox-control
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

For reusable presets or advanced setup, start from a `StealthConfig` and set
its fields. `StealthConfig`, `Proxy` and `Fingerprint` are `#[non_exhaustive]`,
so new settings are not breaking changes and struct literals are not allowed:

```rust
let mut config = StealthConfig::default();
config.headless = false;
config.viewport_width = 1366;
config.viewport_height = 768;
config.timezone = Some("Europe/Berlin".into());

let browser = Browser::launch_with_config(config).await?;

// Presets for advanced config composition
let visible = StealthConfig::visible(); // headless: false
```
