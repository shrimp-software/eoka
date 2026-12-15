//! Chrome launch switches: window and screen sizing, stealth flags and the
//! merge of user list switches into eoka's.

use crate::stealth::fingerprint::{work_area_insets, Fingerprint};
use crate::BrowserConfig;

/// Height of Chrome's tab strip and toolbar in CSS pixels. Measured on
/// `--headless=new` (Chrome 155 and 157): a 1920x1080 window has a 1920x993
/// viewport, the same as a headed window without a bookmarks bar.
const BROWSER_CHROME_HEIGHT: u32 = 87;

/// Common desktop resolutions, smallest first.
const SCREEN_SIZES: &[(u32, u32)] = &[
    (1366, 768),
    (1440, 900),
    (1536, 864),
    (1920, 1080),
    (1920, 1200),
    (2560, 1440),
    (2560, 1600),
    (3840, 2160),
];

/// Outer window size whose native viewport is `width` x `height`.
fn window_size_for_viewport(width: u32, height: u32) -> (u32, u32) {
    (width, height.saturating_add(BROWSER_CHROME_HEIGHT))
}

/// Smallest common screen whose work area (the screen less `insets`)
/// contains the window, or one just big enough when no listed screen does.
fn screen_for_window(width: u32, height: u32, (top, bottom): (u32, u32)) -> (u32, u32) {
    let needed = height.saturating_add(top).saturating_add(bottom);
    SCREEN_SIZES
        .iter()
        .copied()
        .find(|&(screen_width, screen_height)| screen_width >= width && screen_height >= needed)
        .unwrap_or((width, needed))
}

/// The WebRTC IP handling policy that keeps WebRTC to proxied transports.
pub(crate) const WEBRTC_PROXIED_ONLY: &str = "disable_non_proxied_udp";

/// Whether this launch keeps WebRTC behind proxies: it has a proxy (eoka
/// adds the policy), or its `extra_args` set the policy itself.
pub(crate) fn webrtc_proxied_only(config: &BrowserConfig) -> bool {
    let flag = "--webrtc-ip-handling-policy=";
    let chosen = config
        .launch
        .extra_args
        .iter()
        .rev()
        .find_map(|arg| arg.strip_prefix(flag));
    match chosen {
        Some(policy) => policy == WEBRTC_PROXIED_ONLY,
        None => config.proxy.is_some(),
    }
}

/// Back/forward cache bound: one page per tab (Chrome's default is six).
const BACK_FORWARD_CACHE: &str = "BackForwardCacheSize:cache_size/1/foreground_cache_size/1";

/// The file beside an eoka Chromium executable that marks it: such a build
/// takes the identity as switches and needs no injected script for it.
pub(crate) const EOKA_CHROMIUM_MARKER: &str = "eoka-chromium";

/// Whether `chrome` is an eoka Chromium build (see [`EOKA_CHROMIUM_MARKER`]).
pub(crate) fn is_eoka_chromium(chrome: &std::path::Path) -> bool {
    chrome
        .parent()
        .is_some_and(|dir| dir.join(EOKA_CHROMIUM_MARKER).is_file())
}

/// The identity switches an eoka Chromium build reads in place of the
/// evasion scripts (`chromium/patches` in the eoka-chromium tree). Each is
/// passed only when the matching script would have changed something.
pub(super) fn identity_switches(
    stealth: &crate::Stealth,
    fingerprint: &Fingerprint,
) -> Vec<String> {
    let mut args = Vec::new();
    if fingerprint.nav_platform() != crate::stealth::fingerprint::host_nav_platform() {
        args.push(format!("--eoka-platform={}", fingerprint.nav_platform()));
    }
    if stealth.fingerprint_spoofing {
        args.push(format!("--eoka-webgl-vendor={}", fingerprint.webgl_vendor));
        args.push(format!(
            "--eoka-webgl-renderer={}",
            fingerprint.webgl_renderer
        ));
    }
    if !fingerprint.voices.is_empty() {
        if let Ok(voices) = serde_json::to_string(&fingerprint.voices) {
            args.push(format!("--eoka-voices={voices}"));
        }
    }
    let kinds = fingerprint.media_devices.kinds();
    if !kinds.is_empty() {
        args.push(format!("--eoka-media-devices={}", kinds.join(",")));
    }
    let (top, bottom) = work_area_insets(fingerprint.platform);
    if top > 0 || bottom > 0 {
        args.push(format!("--eoka-work-area={top},{bottom}"));
    }
    args
}

/// The languages a stealth launch gives Chrome itself (`--accept-lang`), so
/// `Accept-Language` comes from Chrome's own network stack, last in the
/// header order as a real browser sends it. The per-page CDP override puts
/// it right after `User-Agent`, an order no browser produces. A proxy with a
/// known country gets that country's languages, as the identity will.
/// `None` for plain launches and when `extra_args` set the switch.
pub(super) fn accept_languages(
    config: &BrowserConfig,
    fingerprint: &Fingerprint,
) -> Option<Vec<String>> {
    config.stealth()?;
    if config
        .launch
        .extra_args
        .iter()
        .any(|arg| arg.starts_with("--accept-lang"))
    {
        return None;
    }
    let country = super::super::proxy_country(config)
        .and_then(|country| super::super::context::country_identity(&country).ok());
    let languages = country.map_or_else(
        || fingerprint.languages.clone(),
        |identity| identity.languages,
    );
    (!languages.is_empty()).then_some(languages)
}

/// Features every launch disables (see `stealth_args`).
#[cfg(not(target_os = "macos"))]
const DISABLED_FEATURES: &str = "AutomationControlled,RenderDocument,WebUIOmniboxPopup";
/// On macOS, branded Chrome also clones its app bundle (about 700 MB) into
/// `/private/var/folders/.../X/com.google.Chrome.code_sign_clone/` at every
/// launch, and only a normal quit deletes it: a killed Chrome, or one that
/// gets `SIGTERM`, leaves its copy behind for good. Without
/// `MacAppCodeSignClone` Chrome makes no copy (checked on Chrome 158).
#[cfg(target_os = "macos")]
const DISABLED_FEATURES: &str =
    "AutomationControlled,RenderDocument,WebUIOmniboxPopup,MacAppCodeSignClone";

/// Chrome flags for a stealth launch with this config and fingerprint.
pub(super) fn stealth_args(config: &BrowserConfig, fingerprint: &Fingerprint) -> Vec<String> {
    let launch = &config.launch;
    let (window_width, window_height) =
        window_size_for_viewport(config.viewport.width, config.viewport.height);
    let insets = work_area_insets(fingerprint.platform);
    let (screen_width, screen_height) = screen_for_window(window_width, window_height, insets);
    let mut args = vec![
        // Core automation hiding
        "--disable-blink-features=AutomationControlled".into(),
        // RenderDocument gives every same-site navigation a new frame host
        // and document agents; without it a navigation costs ~30% less
        // Chrome CPU (`examples/bench.rs`). Nothing a page can observe.
        // WebUIOmniboxPopup preloads the address bar's dropdown as a WebUI
        // renderer in every window, ~24 MiB per page eoka opens (each gets
        // its own window); without it the dropdown is drawn natively.
        format!("--disable-features={DISABLED_FEATURES}"),
        // CDPScreenshotNewSurface captures on a separate surface: faster, and the
        // page sees no viewport resize while it happens.
        // NetworkServiceInProcess2 runs the network service in the browser
        // process: one process and ~13 MiB fewer per browser.
        // BackForwardCacheSize keeps one page per tab for Back instead of
        // six: every cached page holds its renderer process, so a tab that
        // browsed 8 sites held ~1 GiB.
        format!("--enable-features=NetworkServiceInProcess2,CDPScreenshotNewSurface,{BACK_FORWARD_CACHE}"),
        // Additional flags to hide automation
        "--disable-infobars".into(),
        // Background tabs keep full-speed timers and rendering. Stock Chrome
        // throttles them (a hidden tab's timers fire about once a second),
        // which stalls pages an automation drives side by side.
        "--disable-renderer-backgrounding".into(),
        "--disable-background-timer-throttling".into(),
        "--disable-backgrounding-occluded-windows".into(),
        // Make browser look natural
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-default-apps".into(),
        "--disable-component-extensions-with-background-pages".into(),
        "--disable-hang-monitor".into(),
        "--disable-prompt-on-repost".into(),
        "--disable-sync".into(),
        "--disable-translate".into(),
        "--metrics-recording-only".into(),
        "--password-store=basic".into(),
        format!("--lang={}", super::CHROME_LANG),
        // Don't apply Chromium's test-only field-trial config: real Chrome
        // never uses it, and it feeds the `X-Client-Data` header.
        "--disable-field-trial-config".into(),
        // The window is the viewport plus Chrome's own toolbar area, so
        // `outerHeight` exceeds `innerHeight` as it does in a real browser.
        format!("--window-size={window_width},{window_height}"),
        // Xvfb and headless sessions have no pointing device, so Blink
        // reports `(pointer: none)` and `(hover: none)`. Desktop bot checks
        // (Cloudflare Turnstile included) cross-check the pointer/hover media
        // queries against a desktop UA. Pin the media-query state to what a
        // real desktop browser reports instead of wrapping `matchMedia` in
        // JS, which leaves a detectable proxy/identity behind.
        "--blink-settings=primaryPointerType=4,availablePointerTypes=4,primaryHoverType=2,availableHoverTypes=2".into(),
    ];
    // New headless mode otherwise reports a fixed 800x600 screen with no
    // panel. The screen must contain the window, so it cannot equal the
    // viewport, and its work area leaves room for the platform's panel, as a
    // desktop's does. Headless takes both through `--screen-info` (Chrome
    // 142+); headed Linux (Xvfb) takes the size through Ozone, and headed
    // windows elsewhere report the real display.
    if launch.headless {
        let (top, bottom) = insets;
        args.push(format!(
            "--screen-info={{{screen_width}x{screen_height} workAreaTop={top} workAreaBottom={bottom}}}"
        ));
    } else if cfg!(target_os = "linux") {
        args.push(format!(
            "--ozone-override-screen-size={screen_width},{screen_height}"
        ));
    }
    if !launch.sandbox {
        args.push("--no-sandbox".into());
    }
    // No Keychain prompt for the profile's encryption key (macOS only).
    if cfg!(target_os = "macos") {
        args.push("--use-mock-keychain".into());
    }
    // Docker's 64 MiB /dev/shm is too small for Chrome's shared memory; a
    // normal /dev/shm is faster than the temporary-file fallback.
    if small_dev_shm() {
        args.push("--disable-dev-shm-usage".into());
    }

    if let Some(languages) = accept_languages(config, fingerprint) {
        args.push(format!("--accept-lang={}", languages.join(",")));
    }

    // User agent. It is empty when the Chrome version could not be read;
    // every page then gets it through `Emulation.setUserAgentOverride` once
    // the running browser reports its version.
    if !fingerprint.user_agent.is_empty() {
        args.push(format!("--user-agent={}", fingerprint.user_agent));
    }

    // Headless mode
    if launch.headless {
        args.push("--headless=new".into());
        // Headless places the window at (10,10), which pushes a full-width
        // window past the right edge of the screen. A maximized window sits
        // at the top of the work area.
        args.push(format!("--window-position=0,{}", insets.0));
    } else {
        // Headed Chrome without a usable GPU (Xvfb, a VM, a server) refuses
        // the SwiftShader fallback and so has no WebGL at all, which real
        // desktops never lack (Sannysoft fails its WebGL rows). Headless
        // already falls back. Machines with a GPU never take the fallback.
        args.push("--enable-unsafe-swiftshader".into());
    }

    // Named profile within user_data_dir
    if let crate::Profile::Durable {
        profile: Some(profile_dir),
        ..
    } = &launch.profile
    {
        args.push(format!("--profile-directory={profile_dir}"));
    }

    // Proxy. WebRTC sends UDP straight from the host (STUN reveals the real
    // public IP); with a proxy, keep it to proxied transports only.
    if let Some(ref proxy) = config.proxy {
        args.push(format!("--proxy-server={}", proxy.server));
        args.push(format!("--webrtc-ip-handling-policy={WEBRTC_PROXIED_ONLY}"));
    }

    // Extra user-supplied args (e.g. --use-fake-ui-for-media-stream)
    merge_extra_args(&mut args, &launch.extra_args);

    args
}

/// Whether `/dev/shm` exists but is smaller than Chrome needs (containers).
fn small_dev_shm() -> bool {
    #[cfg(target_os = "linux")]
    {
        const MIN_BYTES: u64 = 512 * 1024 * 1024;
        let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: the path is a NUL-terminated literal and `stats` is written
        // by statvfs before it is read.
        if unsafe { libc::statvfs(c"/dev/shm".as_ptr(), stats.as_mut_ptr()) } == 0 {
            let stats = unsafe { stats.assume_init() };
            #[expect(
                clippy::useless_conversion,
                reason = "fsblkcnt_t and c_ulong are narrower on some targets"
            )]
            let bytes = u64::from(stats.f_blocks).saturating_mul(u64::from(stats.f_frsize));
            return bytes < MIN_BYTES;
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Switches whose value is a list. Chromium keeps only the last occurrence of a
/// switch, so a user's list is merged into eoka's instead of replacing it.
const LIST_SWITCHES: &[&str] = &[
    "--disable-features",
    "--enable-features",
    "--disable-blink-features",
    "--enable-blink-features",
    "--blink-settings",
];

/// Append `extra` to `args`, folding list switches into an existing occurrence.
/// Entries are deduplicated by name and the user's entry wins, so a user can
/// change the parameters of a feature eoka enables.
fn merge_extra_args(args: &mut Vec<String>, extra: &[String]) {
    // Feature entries may carry `:params` or `<trial`; blink settings are
    // `key=value`. Either way the identity is the leading name.
    fn key(item: &str) -> &str {
        item.split([':', '<', '='])
            .next()
            .unwrap_or_default()
            .trim()
    }
    for arg in extra {
        let list = LIST_SWITCHES.iter().find_map(|switch| {
            arg.strip_prefix(switch)
                .and_then(|rest| rest.strip_prefix('='))
                .map(|value| (*switch, value))
        });
        let Some((switch, value)) = list else {
            args.push(arg.clone());
            continue;
        };
        let prefix = format!("{switch}=");
        let Some(existing) = args.iter_mut().find(|a| a.starts_with(&prefix)) else {
            args.push(arg.clone());
            continue;
        };
        let mut items: Vec<String> = existing
            .get(prefix.len()..)
            .unwrap_or_default()
            .split(',')
            .filter(|item| !item.is_empty())
            .map(str::to_string)
            .collect();
        for item in value.split(',').filter(|item| !item.is_empty()) {
            match items.iter_mut().find(|current| key(current) == key(item)) {
                Some(current) => *current = item.to_string(),
                None => items.push(item.to_string()),
            }
        }
        *existing = format!("{prefix}{}", items.join(","));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_is_taller_than_the_viewport() {
        assert_eq!(window_size_for_viewport(1920, 1080), (1920, 1167));
        assert_eq!(
            window_size_for_viewport(800, u32::MAX),
            (800, u32::MAX),
            "height must not overflow"
        );
    }

    #[test]
    fn screen_contains_the_window() {
        assert_eq!(screen_for_window(1920, 1167, (32, 0)), (1920, 1200));
        assert_eq!(screen_for_window(1280, 807, (0, 48)), (1440, 900));
        // The panel pushes a window that fills a screen to the next size.
        assert_eq!(screen_for_window(1366, 768, (0, 0)), (1366, 768));
        assert_eq!(screen_for_window(1366, 768, (0, 48)), (1440, 900));
        for &(width, height) in &[(1, 1), (1366, 768), (1920, 1167), (2560, 1527)] {
            let (screen_width, screen_height) = screen_for_window(width, height, (25, 0));
            assert!(screen_width >= width && screen_height >= height + 25);
        }
    }

    #[test]
    fn oversized_window_becomes_the_screen() {
        assert_eq!(screen_for_window(5000, 3000, (0, 0)), (5000, 3000));
        assert_eq!(screen_for_window(1000, 4000, (32, 0)), (1000, 4032));
    }

    #[test]
    fn default_launch_arguments_size_window_and_screen() {
        let config = BrowserConfig::default();
        let fingerprint = Fingerprint::resolve(None, None);
        let args = stealth_args(&config, &fingerprint);
        assert!(args.contains(&"--window-size=1920,1167".to_string()));
        let (top, bottom) = work_area_insets(fingerprint.platform);
        let (width, height) = screen_for_window(1920, 1167, (top, bottom));
        let screen =
            format!("--screen-info={{{width}x{height} workAreaTop={top} workAreaBottom={bottom}}}");
        assert!(args.contains(&screen), "{args:?}");
        assert!(args.contains(&format!("--window-position=0,{top}")));

        let visible = stealth_args(&BrowserConfig::visible(), &fingerprint);
        assert!(!visible
            .iter()
            .any(|arg| arg.starts_with("--window-position")));
    }

    // Regression: headed Chrome on a GPU-less host (Xvfb in CI) had no WebGL,
    // so Sannysoft failed its WebGL vendor and renderer rows.
    #[test]
    fn only_headed_launches_allow_software_webgl() {
        let fingerprint = Fingerprint::resolve(None, None);
        let flag = "--enable-unsafe-swiftshader".to_string();
        assert!(stealth_args(&BrowserConfig::visible(), &fingerprint).contains(&flag));
        assert!(!stealth_args(&BrowserConfig::default(), &fingerprint).contains(&flag));
    }

    #[test]
    fn identity_switches_carry_only_what_differs_from_chromium() {
        let stealth = crate::Stealth::default();
        let mut fp = Fingerprint::random("156.0.8078.80");
        fp.voices.clear();
        fp.media_devices.audio_inputs = 0;
        fp.media_devices.audio_outputs = 0;
        fp.media_devices.video_inputs = 0;
        let args = identity_switches(&stealth, &fp);
        assert!(args.iter().all(|a| !a.starts_with("--eoka-voices")));
        assert!(args.iter().all(|a| !a.starts_with("--eoka-media-devices")));
        assert_eq!(
            args.iter().any(|a| a.starts_with("--eoka-platform=")),
            fp.nav_platform() != crate::stealth::fingerprint::host_nav_platform()
        );
        assert_eq!(
            args.iter().any(|a| a.starts_with("--eoka-webgl-renderer=")),
            stealth.fingerprint_spoofing
        );
        let (top, bottom) = work_area_insets(fp.platform);
        assert!(args.contains(&format!("--eoka-work-area={top},{bottom}")));
    }

    #[test]
    fn eoka_chromium_is_marked_by_a_file_beside_it() {
        let dir = std::env::temp_dir().join(format!("eoka-marker-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let chrome = dir.join("chrome");
        std::fs::write(&chrome, b"").unwrap();
        assert!(!is_eoka_chromium(&chrome));
        std::fs::write(dir.join(EOKA_CHROMIUM_MARKER), b"1\n").unwrap();
        assert!(is_eoka_chromium(&chrome));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stealth_args_disable_field_trials() {
        let config = BrowserConfig::default();
        let fp = Fingerprint::random("156.0.8078.80");
        let args = stealth_args(&config, &fp);
        assert!(args.iter().any(|arg| arg == "--disable-field-trial-config"));
    }

    // Regression: Chromium keeps only the last occurrence of a switch, so a
    // user's list switch used to drop eoka's entries.
    #[test]
    fn stealth_args_merge_user_list_switches() {
        let fp = Fingerprint::random("156.0.8078.80");
        let mut config = BrowserConfig::default();
        config.launch.extra_args = vec![
            "--disable-features=Translate,AutomationControlled".into(),
            "--enable-features=Foo:param/1".into(),
            "--disable-blink-features=Bar".into(),
            "--blink-settings=imagesEnabled=false,primaryHoverType=1".into(),
            "--use-fake-ui-for-media-stream".into(),
        ];
        let args = stealth_args(&config, &fp);
        let only = |switch: &str| {
            let prefix = format!("{switch}=");
            let matching: Vec<_> = args.iter().filter(|a| a.starts_with(&prefix)).collect();
            assert_eq!(matching.len(), 1, "{switch} must appear once: {args:?}");
            matching[0].clone()
        };
        assert_eq!(
            only("--disable-features"),
            format!("--disable-features={DISABLED_FEATURES},Translate")
        );
        assert_eq!(
            only("--enable-features"),
            "--enable-features=NetworkServiceInProcess2,CDPScreenshotNewSurface,BackForwardCacheSize:cache_size/1/foreground_cache_size/1,Foo:param/1"
        );
        assert_eq!(
            only("--disable-blink-features"),
            "--disable-blink-features=AutomationControlled,Bar"
        );
        assert_eq!(
            only("--blink-settings"),
            "--blink-settings=primaryPointerType=4,availablePointerTypes=4,primaryHoverType=1,availableHoverTypes=2,imagesEnabled=false"
        );
        assert_eq!(args.last().unwrap(), "--use-fake-ui-for-media-stream");
    }

    // A list switch eoka does not set is appended once, and a repeat of it in
    // extra_args folds into that copy instead of replacing it.
    #[test]
    fn stealth_args_fold_repeated_user_list_switches() {
        let mut config = BrowserConfig::default();
        config.launch.extra_args = vec![
            "--enable-blink-features=Foo".into(),
            "--enable-blink-features=Bar,Foo".into(),
            "--disable-features=Translate".into(),
            "--disable-features=Translate<Trial,Other".into(),
        ];
        let args = stealth_args(&config, &Fingerprint::random("156.0.8078.80"));
        let matching = |prefix: &str| -> Vec<&String> {
            args.iter().filter(|a| a.starts_with(prefix)).collect()
        };
        assert_eq!(
            matching("--enable-blink-features="),
            ["--enable-blink-features=Foo,Bar"]
        );
        assert_eq!(
            matching("--disable-features="),
            [&format!(
                "--disable-features={DISABLED_FEATURES},Translate<Trial,Other"
            )]
        );
    }

    // Accept-Language set per page through CDP lands right after User-Agent;
    // Chrome's own (`--accept-lang`) comes last, as a real browser's does.
    #[test]
    fn stealth_args_let_chrome_send_accept_language() {
        let fp = Fingerprint::random("156.0.8078.80");
        let flag = format!("--accept-lang={}", fp.languages.join(","));
        assert!(stealth_args(&BrowserConfig::default(), &fp).contains(&flag));
        assert_eq!(accept_languages(&BrowserConfig::plain(), &fp), None);
        let mut own = BrowserConfig::default();
        own.launch.extra_args.push("--accept-lang=fr-FR".into());
        assert_eq!(accept_languages(&own, &fp), None);
        let german = BrowserConfig {
            proxy: Some(crate::Proxy::new("http://127.0.0.1:8080").with_country("DE")),
            ..BrowserConfig::default()
        };
        assert_eq!(
            accept_languages(&german, &fp)
                .and_then(|l| l.first().cloned())
                .as_deref(),
            Some("de-DE")
        );
    }

    // Regression: site isolation was "disabled" with names that are not
    // features (`site-per-process` is a switch), which changed nothing.
    #[test]
    fn stealth_args_do_not_carry_noop_isolation_features() {
        let args = stealth_args(
            &BrowserConfig::default(),
            &Fingerprint::random("156.0.8078.80"),
        );
        assert!(!args
            .iter()
            .any(|a| a.contains("site-per-process") || a.contains("IsolateOrigins")));
    }

    // Regression: WebRTC UDP bypassed a configured proxy (STUN leaks the host
    // IP); only proxied sessions are restricted.
    #[test]
    fn stealth_args_keep_webrtc_behind_a_proxy() {
        let fp = Fingerprint::random("156.0.8078.80");
        let policy = "--webrtc-ip-handling-policy=disable_non_proxied_udp";
        let direct = stealth_args(&BrowserConfig::default(), &fp);
        assert!(!direct
            .iter()
            .any(|a| a.starts_with("--webrtc-ip-handling-policy")));
        assert!(!webrtc_proxied_only(&BrowserConfig::default()));
        let proxied = BrowserConfig {
            proxy: Some(crate::Proxy::new("http://127.0.0.1:8080")),
            ..BrowserConfig::default()
        };
        assert!(stealth_args(&proxied, &fp).iter().any(|a| a == policy));
        assert!(webrtc_proxied_only(&proxied));
        let mut opted_in = BrowserConfig::default();
        opted_in.launch.extra_args.push(policy.into());
        assert!(webrtc_proxied_only(&opted_in));
        let mut opted_out = proxied;
        opted_out
            .launch
            .extra_args
            .push("--webrtc-ip-handling-policy=default".into());
        assert!(!webrtc_proxied_only(&opted_out));
    }

    // Regression: Xvfb/headless has no pointing device, so Blink reports
    // `(pointer: none)` / `(hover: none)`. Desktop bot checks cross-check those
    // against a desktop UA; the launch args must pin the desktop state.
    #[test]
    fn stealth_args_pin_desktop_pointer_and_hover() {
        let config = BrowserConfig::default();
        let fp = Fingerprint::random("156.0.8078.80");
        let args = stealth_args(&config, &fp);
        assert!(args.iter().any(|arg| {
            arg == "--blink-settings=primaryPointerType=4,availablePointerTypes=4,primaryHoverType=2,availableHoverTypes=2"
        }));
    }
}
