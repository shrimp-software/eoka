//! Platform-specific fingerprint defaults and lookup tables.

use super::{choose, Platform, SpeechVoice};

/// Fallback timezones when the host's own zone is unusable (UTC servers,
/// Windows). Every identity speaks en-US, so these are US zones, repeated
/// roughly in proportion to population.
pub(super) const FALLBACK_TIMEZONES: &[&str] = &[
    "America/New_York",
    "America/New_York",
    "America/New_York",
    "America/New_York",
    "America/Chicago",
    "America/Chicago",
    "America/Chicago",
    "America/Denver",
    "America/Phoenix",
    "America/Los_Angeles",
    "America/Los_Angeles",
    "America/Los_Angeles",
];

/// IANA areas that name a place people live. `Etc/UTC`, `UTC` and the like
/// mark a server, so they never stand in for a user's zone.
const REGIONAL_AREAS: &[&str] = &[
    "Africa/",
    "America/",
    "Asia/",
    "Atlantic/",
    "Australia/",
    "Europe/",
    "Indian/",
    "Pacific/",
];

/// Whether `zone` is an IANA name for a populated region.
pub(super) fn is_regional_timezone(zone: &str) -> bool {
    REGIONAL_AREAS
        .iter()
        .any(|area| zone.strip_prefix(area).is_some_and(|rest| !rest.is_empty()))
        && zone
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/_-+".contains(&byte))
}

/// The host's IANA zone from `TZ` or the `/etc/localtime` link, when it
/// names a populated region. The browser's IP is the host's unless a proxy
/// is set, so this is the zone a detector expects.
pub(super) fn host_timezone() -> Option<String> {
    static ZONE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    ZONE.get_or_init(|| {
        let from_env = std::env::var("TZ")
            .ok()
            .map(|zone| zone.trim_start_matches(':').to_string());
        let from_link = || {
            let target = std::fs::read_link("/etc/localtime").ok()?;
            let target = target.to_str()?;
            let (_, zone) = target.rsplit_once("zoneinfo/")?;
            Some(zone.to_string())
        };
        from_env
            .filter(|zone| is_regional_timezone(zone))
            .or_else(|| from_link().filter(|zone| is_regional_timezone(zone)))
    })
    .clone()
}

/// macOS client-hint platform versions (UA string is frozen at `10_15_7`).
pub(super) const MACOS_CH_VERSIONS: &[&str] =
    &["13.6.0", "14.4.1", "14.5.0", "14.6.1", "15.0.0", "15.1.0"];

/// Windows client-hint platform versions.
pub(super) const WINDOWS_CH_VERSIONS: &[&str] = &["10.0.0", "15.0.0"];

/// Linux client-hint platform versions for a Linux identity on another
/// host. Chromium reports the kernel version here rather than the
/// distribution release; on a Linux host it is the host's own.
pub(super) const LINUX_CH_VERSIONS: &[&str] = &["5.15.0", "6.8.0"];

/// The running kernel as Chrome reports it in the client hints: its leading
/// `major.minor.patch` (`6.8.0-41-generic` is `6.8.0`).
fn host_kernel_version() -> Option<String> {
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").ok()?;
    let numeric: String = release
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let parts: Vec<&str> = numeric.split('.').filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        [major, minor, patch, ..] => Some(format!("{major}.{minor}.{patch}")),
        [major, minor] => Some(format!("{major}.{minor}.0")),
        _ => None,
    }
}

/// WebGL renderers for Mac. Apple silicon only: macOS identities claim the
/// `arm` client-hint architecture, which an Intel GPU would contradict.
/// Current Chrome on macOS renders through ANGLE's Metal backend.
pub(super) const WEBGL_RENDERERS_MAC: &[&str] = &[
    "ANGLE (Apple, ANGLE Metal Renderer: Apple M1, Unspecified Version)",
    "ANGLE (Apple, ANGLE Metal Renderer: Apple M1 Pro, Unspecified Version)",
    "ANGLE (Apple, ANGLE Metal Renderer: Apple M2, Unspecified Version)",
    "ANGLE (Apple, ANGLE Metal Renderer: Apple M3, Unspecified Version)",
];

/// WebGL renderers for Windows
pub(super) const WEBGL_RENDERERS_WINDOWS: &[&str] = &[
    "ANGLE (NVIDIA, NVIDIA GeForce RTX 3080 Direct3D11 vs_5_0 ps_5_0, D3D11)",
    "ANGLE (NVIDIA, NVIDIA GeForce RTX 4070 Direct3D11 vs_5_0 ps_5_0, D3D11)",
    "ANGLE (NVIDIA, NVIDIA GeForce GTX 1080 Direct3D11 vs_5_0 ps_5_0, D3D11)",
    "ANGLE (AMD, AMD Radeon RX 6800 XT Direct3D11 vs_5_0 ps_5_0, D3D11)",
    "ANGLE (Intel, Intel(R) UHD Graphics 770 Direct3D11 vs_5_0 ps_5_0, D3D11)",
];

/// WebGL renderers for Linux, as Chrome reports them on Mesa and NVIDIA
/// drivers. Software renderers (`SwiftShader`, llvmpipe) must not appear here:
/// they mark a headless host or VM. None names a kernel (AMD's radeonsi
/// strings do), which the client-hint platform version would contradict.
pub(super) const WEBGL_RENDERERS_LINUX: &[&str] = &[
    "ANGLE (Intel, Mesa Intel(R) UHD Graphics 620 (KBL GT2), OpenGL 4.6)",
    "ANGLE (Intel, Mesa Intel(R) UHD Graphics 630 (CFL GT2), OpenGL 4.6)",
    "ANGLE (Intel, Mesa Intel(R) Xe Graphics (TGL GT2), OpenGL 4.6)",
    "ANGLE (NVIDIA Corporation, NVIDIA GeForce GTX 1660 SUPER/PCIe/SSE2, OpenGL 4.5.0)",
    "ANGLE (NVIDIA Corporation, NVIDIA GeForce RTX 3060/PCIe/SSE2, OpenGL 4.5.0)",
];

/// Platform-typical fallback voices for `speechSynthesis.getVoices()`. Stock
/// Linux Chrome has none (empty list = pass-through); Alex/Samantha are
/// macOS-only, David/Zira are Windows-only.
pub(super) fn default_voices_for(platform: Platform) -> Vec<SpeechVoice> {
    let voices: &[(&str, &str, bool, bool)] = match platform {
        Platform::MacOS => &[
            ("Alex", "en-US", true, true),
            ("Samantha", "en-US", true, false),
            ("Victoria", "en-US", true, false),
            ("Daniel", "en-GB", true, false),
            ("Google US English", "en-US", false, false),
        ],
        Platform::Windows => &[
            (
                "Microsoft David - English (United States)",
                "en-US",
                true,
                true,
            ),
            (
                "Microsoft Zira - English (United States)",
                "en-US",
                true,
                false,
            ),
            (
                "Microsoft Mark - English (United States)",
                "en-US",
                true,
                false,
            ),
            ("Google US English", "en-US", false, false),
        ],
        Platform::Linux => &[],
    };
    voices
        .iter()
        .map(|(name, lang, local, default)| SpeechVoice {
            name: (*name).to_string(),
            lang: (*lang).to_string(),
            local_service: *local,
            default: *default,
            voice_uri: (*name).to_string(),
        })
        .collect()
}

/// The unmasked vendor Chrome reports alongside an ANGLE renderer string:
/// `ANGLE (Intel, ...)` pairs with `Google Inc. (Intel)`.
pub(super) fn webgl_vendor_for(renderer: &str) -> String {
    let vendor = renderer
        .strip_prefix("ANGLE (")
        .and_then(|rest| rest.split(',').next())
        .unwrap_or("Google");
    format!("Google Inc. ({vendor})")
}

/// A WebGL (vendor, renderer) pair for a platform.
pub(super) fn platform_webgl(platform: Platform) -> (String, String) {
    let renderer = *choose(match platform {
        Platform::MacOS => WEBGL_RENDERERS_MAC,
        Platform::Windows => WEBGL_RENDERERS_WINDOWS,
        Platform::Linux => WEBGL_RENDERERS_LINUX,
    });
    (webgl_vendor_for(renderer), renderer.to_string())
}

/// Client-hint platform version for a platform: the host's kernel for a
/// Linux identity on Linux.
pub(super) fn platform_version(platform: Platform) -> String {
    if platform == Platform::Linux && super::native_platform() == Platform::Linux {
        if let Some(version) = host_kernel_version() {
            return version;
        }
    }
    choose(match platform {
        Platform::MacOS => MACOS_CH_VERSIONS,
        Platform::Windows => WINDOWS_CH_VERSIONS,
        Platform::Linux => LINUX_CH_VERSIONS,
    })
    .to_string()
}
