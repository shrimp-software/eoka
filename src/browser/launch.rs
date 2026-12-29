//! Chrome launch preparation, profile ownership and identity selection.

mod args;
mod version_cache;

use super::discovery::find_chrome;
#[cfg(unix)]
use crate::cdp::transport::chrome_version_output;
use crate::cdp::transport::{
    launch_chrome_with_profile_dir, names_debugging_port, stop_child, DevTools, DevToolsChannel,
    RuntimeDirectory,
};
use crate::stealth::fingerprint::Fingerprint;
use crate::{BrowserConfig, Error, Result};
pub(crate) use args::webrtc_proxied_only;
use args::{identity_switches, is_eoka_chromium, stealth_args};
use std::{
    path::{Path, PathBuf},
    process::Child,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

/// The interface language every launch passes as `--lang`; a fingerprint
/// whose first language differs gets `Emulation.setLocaleOverride`.
pub(super) const CHROME_LANG: &str = "en-US";

/// Cancels a blocking launch when dropped (the launching future was dropped).
pub(super) struct LaunchCancellation(Arc<AtomicBool>);

impl LaunchCancellation {
    pub(super) fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    /// The flag the blocking launch polls; set once this value drops.
    pub(super) fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.0)
    }
}

impl Drop for LaunchCancellation {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Profile location; ephemeral profiles are owned by the runtime directory.
struct BrowserProfile {
    path: PathBuf,
    owned: bool,
}

impl BrowserProfile {
    fn create(config: &BrowserConfig, runtime: &RuntimeDirectory) -> Result<Self> {
        if let Some(path) = config.launch.profile.user_data_dir() {
            let path = path.to_path_buf();
            std::fs::create_dir_all(&path)?;
            Ok(Self { path, owned: false })
        } else {
            let path = runtime.path().join("profile");
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new().mode(0o700).create(&path)?;
            }
            #[cfg(not(unix))]
            std::fs::create_dir(&path)?;
            write_preferences(
                &path,
                &crate::download::without_verbatim_prefix(runtime.path().join("downloads")),
            )?;
            Ok(Self { path, owned: true })
        }
    }
}

/// The preferences of an ephemeral profile. A durable one is the user's and
/// keeps its own.
///
/// - The default download folder is in the runtime directory, so a download no
///   `DownloadWatch` asked for (a link that turns out to be a file) is removed
///   with the profile instead of piling up in the user's own Downloads folder.
/// - Printing is off: headed, `window.print()` holds the page until somebody
///   answers the print preview, which no CDP command can. Without the preview
///   a headless print ends as well: its `afterprint` never came, and until the
///   next navigation `Page.printToPDF` failed with "already being printed".
fn write_preferences(profile: &Path, downloads: &Path) -> Result<()> {
    let default = profile.join("Default");
    std::fs::create_dir(&default)?;
    let preferences = serde_json::json!({
        "download": { "default_directory": downloads },
        "printing": { "enabled": false, "print_preview_disabled": true },
    });
    crate::util::write_private(
        &default.join("Preferences"),
        preferences.to_string().as_bytes(),
    )?;
    Ok(())
}

/// Result of synchronous browser preparation. Until the child is transferred
/// to `Transport`, dropping this value kills Chrome and reclaims its profile.
pub(super) struct PreparedBrowserLaunch {
    /// `None` once taken.
    pub(super) chrome: Option<PreparedChrome>,
    pub(super) fingerprint: Fingerprint,
    pub(super) runtime: Option<RuntimeDirectory>,
    /// The spawned Chrome is an eoka Chromium build with the identity
    /// switches, so pages need no evasion script for them.
    pub(super) native_identity: bool,
    /// The languages the spawned Chrome sends by itself (`--accept-lang`);
    /// `None` when eoka did not start it with them.
    pub(super) accept_languages: Option<Vec<String>>,
}

/// The Chrome a launch talks to.
pub(super) enum PreparedChrome {
    /// A Chrome this launch started.
    Spawned { child: Child, devtools: DevTools },
    /// A Chrome already running on the durable profile (see
    /// `try_attach_existing`).
    Running { ws_url: String },
}

impl Drop for PreparedBrowserLaunch {
    fn drop(&mut self) {
        if let Some(PreparedChrome::Spawned { mut child, .. }) = self.chrome.take() {
            if let Err(error) = stop_child(&mut child) {
                tracing::warn!("Failed to clean up unclaimed Chrome launch: {}", error);
            }
        }
    }
}

/// Check whether a Chrome instance is already running on `profile_dir` and,
/// if so, return the ws:// URL to attach to instead of spawning a second
/// process. A second `--user-data-dir=<same dir>` launch would silently be
/// handed off to the running instance over Chrome's `SingletonSocket` and
/// exit without ever printing a `DevTools` URL, so this must run first.
///
/// Returns `Ok(None)` when there's nothing to attach to (no lock, a stale
/// lock that was just cleared, or a platform where reuse detection isn't
/// implemented) — the caller should spawn normally. Returns `Err` when a
/// live instance exists but can't safely be attached to (reuse not allowed,
/// headless/headed mismatch, no debug port, or an unresponsive port).
fn try_attach_existing(
    profile_dir: &Path,
    want_headless: bool,
    require_sandbox: bool,
    allow_reuse: bool,
) -> Result<Option<String>> {
    use crate::cdp::{discover, profile};

    let Some(owner) = profile::read_singleton_lock(profile_dir) else {
        return Ok(None);
    };

    if !owner.is_live() {
        // Stale lock left behind by a crashed/killed Chrome, or by one on
        // another host. Clear it so a normal spawn below can proceed.
        let _ = std::fs::remove_file(profile_dir.join("SingletonLock"));
        return Ok(None);
    }
    let pid = owner.pid;

    if !allow_reuse {
        return Err(Error::launch(
            "A Chrome instance is already running on this profile; explicit executable or runtime policy requires a new process",
        ));
    }

    let argv = profile::read_process_argv(pid);
    // Sandboxing is the default, so reuse stays possible, but only of the
    // same pid we attach to, verifiably launched without sandbox-disabling
    // flags. Unreadable argv is unverified, never assumed sandboxed.
    if require_sandbox
        && argv
            .as_ref()
            .is_none_or(|argv| argv.iter().any(|arg| disables_sandbox(arg)))
    {
        return Err(Error::launch(format!(
            "A Chrome instance (pid {}) is already running on profile {} without a verifiable \
             sandbox; close it, or set LaunchOptions.sandbox = false to borrow it",
            pid,
            profile_dir.display()
        )));
    }
    // Check the cheap local signal before touching the network — a
    // headless/headed mismatch always fails the attach, so there's no
    // reason to round-trip to Chrome's DevTools port first.
    if let Some(argv) = argv {
        let running_headless = argv.iter().any(|arg| arg.starts_with("--headless"));
        if running_headless != want_headless {
            let (running, requested) = if running_headless {
                ("headless", "headed")
            } else {
                ("non-headless", "headless")
            };
            return Err(Error::launch(format!(
                "A {} Chrome instance (pid {}) is already running on profile {}; close it \
                 before requesting {} mode, or drop that flag for this launch",
                running,
                pid,
                profile_dir.display(),
                requested
            )));
        }
    }

    let Some(port) = profile::read_devtools_active_port(profile_dir) else {
        return Err(Error::launch(format!(
            "A Chrome instance (pid {}) is already running on profile {}, but it wasn't \
             launched with a debug port; close it first or relaunch it with \
             --remote-debugging-port",
            pid,
            profile_dir.display()
        )));
    };

    let ws_url = discover::discover_browser_ws("127.0.0.1", port).map_err(|e| {
        Error::launch(format!(
            "A Chrome instance (pid {}) is already running on profile {}, but its DevTools \
             port {} isn't responding: {}",
            pid,
            profile_dir.display(),
            port,
            e
        ))
    })?;

    Ok(Some(ws_url))
}

pub(super) fn prepare_browser_launch(
    config: &BrowserConfig,
    cancelled: &AtomicBool,
) -> Result<PreparedBrowserLaunch> {
    if cancelled.load(Ordering::Acquire) {
        return Err(Error::launch("Browser launch was cancelled"));
    }
    let viewport = config.viewport;
    crate::cdp::types::EmulationSetDeviceMetricsOverride::new(
        viewport.width,
        viewport.height,
        viewport.device_scale_factor,
    )?;
    let launch = &config.launch;
    let (user_agent, timezone) = config.identity();
    if let Some(user_agent) = user_agent {
        crate::stealth::fingerprint::check_user_agent(user_agent)?;
    }
    validate_sandbox_args(config)?;
    let explicit_chrome = launch
        .chrome_path
        .as_deref()
        .map(validate_executable)
        .transpose()?;
    let runtime = RuntimeDirectory::create(launch.runtime_dir.as_deref())?;
    let profile = BrowserProfile::create(config, &runtime)?;

    // Only a durable, user-owned profile can already have a live Chrome on
    // it — ephemeral profiles are freshly created above and can't collide.
    if !profile.owned {
        // An explicit or patched executable, or a runtime directory, asks for
        // a process eoka starts, so a running instance can't stand in for it.
        let allow_reuse =
            launch.chrome_path.is_none() && launch.runtime_dir.is_none() && !launch.patch_binary;
        if let Some(ws_url) =
            try_attach_existing(&profile.path, launch.headless, launch.sandbox, allow_reuse)?
        {
            tracing::info!("Reusing running Chrome on profile {:?}", profile.path);
            let fingerprint = Fingerprint::resolve_for_profile(
                user_agent,
                timezone,
                Some(profile.path.as_path()),
            )?;
            return Ok(PreparedBrowserLaunch {
                chrome: Some(PreparedChrome::Running { ws_url }),
                fingerprint,
                runtime: None,
                native_identity: false,
                accept_languages: None,
            });
        }
    }

    let chrome_path = match explicit_chrome {
        Some(path) => path,
        None => validate_executable(&find_chrome()?)?,
    };

    let chrome_path = if launch.patch_binary {
        patched_chrome(&chrome_path, runtime.path())?
    } else {
        chrome_path
    };

    let detected_version = if user_agent.is_none() {
        installed_chrome_version(&chrome_path, runtime.path(), cancelled)
    } else {
        None
    };
    let fingerprint = Fingerprint::resolve_for_launch(
        user_agent,
        detected_version.as_deref(),
        timezone,
        (!profile.owned).then_some(profile.path.as_path()),
    )?;

    if !config.is_plain() {
        warn_on_missing_fonts();
    }
    let mut args = stealth_args(config, &fingerprint);
    let accept_languages = args::accept_languages(config, &fingerprint);
    let native_stealth = config.stealth().filter(|_| is_eoka_chromium(&chrome_path));
    if let Some(stealth) = native_stealth {
        args.extend(identity_switches(stealth, &fingerprint));
    }
    let native_identity = native_stealth.is_some();
    args.push(format!("--user-data-dir={}", profile.path.display()));
    // An eoka-owned profile has no tabs to restore and every page is opened
    // through CDP, so skip the startup window: Chrome then answers DevTools
    // about 30ms sooner, and the first page opens no later.
    if profile.owned && !config.is_plain() && !args.iter().any(|a| a == "--no-startup-window") {
        args.push("--no-startup-window".into());
    }

    tracing::info!("Launching Chrome from {:?}", chrome_path);
    let (child, devtools) = launch_chrome_with_profile_dir(
        &chrome_path,
        &args,
        &profile.path,
        devtools_channel(config, profile.owned, &args),
        runtime.path(),
        cancelled,
    )?;
    Ok(PreparedBrowserLaunch {
        chrome: Some(PreparedChrome::Spawned { child, devtools }),
        fingerprint,
        runtime: Some(runtime),
        native_identity,
        accept_languages,
    })
}

/// An ephemeral stealth launch talks over Chrome's `DevTools` pipe, so no
/// local process can reach the browser through a port. Plain mode and
/// durable profiles keep a port, since other processes attach through it,
/// as does a launch whose `extra_args` name one. Windows has no pipe.
fn devtools_channel(
    config: &BrowserConfig,
    ephemeral_profile: bool,
    args: &[String],
) -> DevToolsChannel {
    let wants_pipe = ephemeral_profile && !config.is_plain() && !names_debugging_port(args);
    #[cfg(unix)]
    if wants_pipe {
        return DevToolsChannel::Pipe;
    }
    #[cfg(not(unix))]
    let _ = wants_pipe;
    DevToolsChannel::Port {
        live_session: config.is_plain(),
    }
}

fn validate_executable(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(Error::invalid_argument("chrome_path must be absolute"));
    }
    let metadata = std::fs::metadata(path).map_err(|error| {
        Error::invalid_argument(format!(
            "Invalid Chrome executable {}: {}",
            path.display(),
            error
        ))
    })?;
    if !metadata.is_file() {
        return Err(Error::invalid_argument(format!(
            "Chrome executable is not a file: {}",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(Error::invalid_argument(format!(
                "Chrome executable is not executable: {}",
                path.display()
            )));
        }
    }
    std::fs::File::open(path).map_err(|error| {
        Error::invalid_argument(format!(
            "Cannot read Chrome executable {}: {}",
            path.display(),
            error
        ))
    })?;
    Ok(std::fs::canonicalize(path)?)
}

/// Chromium accepts `--`, `-` (and `/` on Windows) switch prefixes and
/// matches names case-insensitively on Windows, so normalize before matching.
/// Includes switches that run sandboxed code in the browser process.
fn disables_sandbox(arg: &str) -> bool {
    let name = arg.split('=').next().unwrap_or(arg);
    let name = name.trim_start_matches(['-', '/']).to_ascii_lowercase();
    matches!(
        name.as_str(),
        "no-sandbox"
            | "no-sandbox-and-elevated"
            | "disable-sandbox"
            | "disable-setuid-sandbox"
            | "disable-seccomp-filter-sandbox"
            | "disable-namespace-sandbox"
            | "disable-gpu-sandbox"
            | "no-zygote"
            | "single-process"
            | "in-process-gpu"
    )
}

fn validate_sandbox_args(config: &BrowserConfig) -> Result<()> {
    for arg in &config.launch.extra_args {
        if disables_sandbox(arg) {
            return Err(Error::invalid_argument(format!(
                "Sandbox arguments must use LaunchOptions.sandbox, not extra_args: {arg}",
            )));
        }
    }
    Ok(())
}

fn installed_chrome_version(
    chrome_path: &Path,
    runtime: &Path,
    cancelled: &AtomicBool,
) -> Option<String> {
    #[cfg(unix)]
    let version = version_cache::lookup(chrome_path, || {
        let output = chrome_version_output(chrome_path, runtime, cancelled)?;
        parse_full_version(&String::from_utf8_lossy(&output))
    })?;
    #[cfg(not(unix))]
    let version = {
        let _ = (runtime, cancelled);
        version_cache::lookup(chrome_path, || installed_version_directory(chrome_path))?
    };
    Fingerprint::native_chrome_user_agent(&version).map(|_| version)
}

/// The newest `a.b.c.d` directory beside the executable.
///
/// A Windows install keeps its binaries in a directory named after the
/// version next to `chrome.exe`, and `chrome.exe --version` starts the browser
/// instead of printing a version.
#[cfg(any(not(unix), test))]
fn installed_version_directory(chrome_path: &Path) -> Option<String> {
    std::fs::read_dir(chrome_path.parent()?)
        .ok()?
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_full_version(name))
        .max_by_key(|name| {
            name.split('.')
                .map(|part| part.parse::<u64>().unwrap_or(0))
                .collect::<Vec<_>>()
        })
}

/// The first `a.b.c.d` token of `chrome --version` output.
#[cfg(unix)]
fn parse_full_version(output: &str) -> Option<String> {
    output
        .split_whitespace()
        .find(|part| is_full_version(part))
        .map(str::to_owned)
}

/// Whether `version` is exactly four dot-separated runs of ASCII digits.
fn is_full_version(version: &str) -> bool {
    version.split('.').count() == 4
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

#[cfg(all(test, unix))]
mod tests;

/// The cached patched copy of `chrome_path` (`LaunchOptions::patch_binary`).
#[cfg(feature = "patcher")]
fn patched_chrome(chrome_path: &Path, runtime: &Path) -> Result<PathBuf> {
    crate::stealth::ChromePatcher::for_launch(chrome_path, runtime)?.get_patched_path()
}

/// Without the `patcher` feature, `LaunchOptions::patch_binary` refuses the launch
/// rather than silently running an unpatched Chrome.
#[cfg(not(feature = "patcher"))]
fn patched_chrome(_chrome_path: &Path, _runtime: &Path) -> Result<PathBuf> {
    Err(Error::launch(
        "LaunchOptions::patch_binary needs eoka's `patcher` cargo feature, which this build disabled",
    ))
}

/// Font families a desktop Linux install has at least this many of; minimal
/// containers have a handful.
const DESKTOP_FONT_FAMILIES: usize = 20;

/// Warn once when the Linux host's fonts mark it as a server: pages measure
/// which fonts render (and whether emoji draw as boxes), and a container's
/// few fonts with no colour emoji stand out from every desktop. See the
/// configuration guide's font section for the packages to install.
fn warn_on_missing_fonts() {
    static CHECKED: std::sync::Once = std::sync::Once::new();
    if !cfg!(target_os = "linux") {
        return;
    }
    CHECKED.call_once(|| {
        let Ok(output) = std::process::Command::new("fc-list")
            .args([":", "family"])
            .output()
        else {
            tracing::warn!("fontconfig (fc-list) is missing: pages will see almost no fonts; install a desktop font set (see docs/configuration.md#fonts)");
            return;
        };
        let listing = String::from_utf8_lossy(&output.stdout);
        let families: std::collections::HashSet<&str> = listing
            .lines()
            .flat_map(|line| line.split(','))
            .map(str::trim)
            .filter(|family| !family.is_empty())
            .collect();
        let emoji = families
            .iter()
            .any(|family| family.to_ascii_lowercase().contains("emoji"));
        if families.len() < DESKTOP_FONT_FAMILIES || !emoji {
            tracing::warn!(
                families = families.len(),
                emoji,
                "this host has a server's font set, which pages can measure; install a desktop font set with a colour emoji font (see docs/configuration.md#fonts)"
            );
        }
    });
}
