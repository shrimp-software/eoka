//! Browser fingerprint generation
//!
//! Generates realistic, internally consistent browser fingerprints.
//!
//! Ephemeral browsers may use a random identity. A browser backed by a durable
//! user-data directory must not: changing WebGL, CPU, or memory values between
//! visits makes a supposedly persistent login look like a new device.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

mod catalog;
use catalog::{default_voices_for, platform_version, platform_webgl};

const PERSISTED_FINGERPRINT_FILE: &str = ".eoka-fingerprint.json";

/// Pick a random element from a slice
fn choose<T>(slice: &[T]) -> &T {
    &slice[fastrand::usize(..slice.len())]
}

/// A system text-to-speech voice as reported by `speechSynthesis.getVoices()`.
/// Field names serialize exactly as the Web Speech API spells them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct SpeechVoice {
    /// Voice display name, e.g. "Alex".
    pub name: String,
    /// BCP-47 language tag, e.g. "en-US".
    pub lang: String,
    /// Whether the voice is available offline.
    pub local_service: bool,
    /// Whether this is the platform default voice.
    pub default: bool,
    /// Voice identifier (same as `name` for system voices).
    #[serde(rename = "voiceURI")]
    pub voice_uri: String,
}

/// Typical audio/video hardware for one identity, as produced by a fake
/// `mediaDevices.enumerateDevices()` when the real list is empty. Before a
/// page holds a capture permission Chrome lists at most one device of each
/// kind, so a count above zero shows as one device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MediaDevicesSpec {
    /// Microphone count.
    pub audio_inputs: u32,
    /// Speaker/output count.
    pub audio_outputs: u32,
    /// Camera count.
    pub video_inputs: u32,
}

impl Default for MediaDevicesSpec {
    fn default() -> Self {
        Self {
            audio_inputs: 1,
            audio_outputs: 1,
            video_inputs: 1,
        }
    }
}

impl MediaDevicesSpec {
    /// The device kinds a page sees, in Chrome's order.
    pub(crate) fn kinds(&self) -> Vec<&'static str> {
        [
            ("audioinput", self.audio_inputs),
            ("videoinput", self.video_inputs),
            ("audiooutput", self.audio_outputs),
        ]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(kind, _)| kind)
        .collect()
    }

    /// Plausible hardware for a claimed platform. Windows/macOS identities
    /// look like laptops (webcam present); Linux desktops frequently have
    /// none.
    fn for_platform(platform: Platform) -> Self {
        match platform {
            Platform::Linux => Self {
                video_inputs: *choose(&[0, 0, 1]),
                ..Self::default()
            },
            _ => Self {
                audio_inputs: 1,
                audio_outputs: *choose(&[1, 2]),
                video_inputs: 1,
            },
        }
    }
}

/// The UA string for a platform + Chrome full version. Like Chrome itself
/// (user-agent reduction), it names only the major version: `Chrome/156.0.0.0`.
/// The full version appears only in the client hints' full version list.
fn ua_for(platform: Platform, chrome_full_version: &str) -> String {
    let chrome_full_version = reduced_version(chrome_full_version);
    match platform {
        Platform::MacOS => format!(
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{chrome_full_version} Safari/537.36"
        ),
        Platform::Windows => format!(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{chrome_full_version} Safari/537.36"
        ),
        Platform::Linux => format!(
            "Mozilla/5.0 (X11; Linux {}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{} Safari/537.36",
            native_linux_arch(), chrome_full_version
        ),
    }
}

/// Browser fingerprint data — a single coherent identity.
///
/// # Examples
///
/// ```
/// let fingerprint = eoka::Fingerprint::random("156.0.8078.80");
/// assert!(fingerprint.user_agent.contains("Chrome/156.0.0.0"));
/// assert_eq!(fingerprint.chrome_full_version, "156.0.8078.80");
/// assert!(!fingerprint.languages.is_empty());
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fingerprint {
    /// Full User-Agent string.
    pub user_agent: String,
    /// Operating system platform.
    pub platform: Platform,
    /// Chrome major version, e.g. "156" (drives `Sec-CH-UA` brand versions).
    /// Empty until the Chrome version is known: a launch reads it from the
    /// browser it starts.
    pub chrome_major: String,
    /// Chrome full version, e.g. "156.0.8078.80". Empty until known, like
    /// `chrome_major`, and so is `user_agent` when no agent was configured.
    pub chrome_full_version: String,
    /// Client-hint OS version, e.g. "15.0.0".
    pub platform_version: String,
    /// IANA timezone name.
    pub timezone: String,
    /// `navigator.languages` list.
    pub languages: Vec<String>,
    /// Spoofed WebGL unmasked vendor.
    pub webgl_vendor: String,
    /// Spoofed WebGL unmasked renderer.
    pub webgl_renderer: String,
    /// Stable canvas/audio perturbation seed for this identity.
    #[serde(default = "random_noise_seed")]
    pub noise_seed: u32,
    /// Platform-typical fallback for `speechSynthesis.getVoices()` when the
    /// real list is empty (empty for Linux: stock Linux Chrome has none).
    pub voices: Vec<SpeechVoice>,
    /// Fake `mediaDevices.enumerateDevices()` hardware counts when the real
    /// list is empty.
    pub media_devices: MediaDevicesSpec,
}

/// Operating system platform for a fingerprint.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Platform {
    /// macOS.
    MacOS,
    /// Windows.
    Windows,
    /// Linux.
    Linux,
}

impl Fingerprint {
    /// Build a platform-consistent UA for the actual Chrome binary Eoka is
    /// launching. This avoids advertising an obsolete Chrome release while
    /// the browser exposes a newer TLS and JavaScript surface.
    pub fn native_chrome_user_agent(chrome_full_version: &str) -> Option<String> {
        if chrome_full_version
            .split('.')
            .any(|part| part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()))
        {
            return None;
        }
        Some(ua_for(native_platform(), chrome_full_version))
    }

    /// Build a fully coherent identity for a platform + Chrome version.
    /// CPU count and memory are not part of it: Chrome reports the host's,
    /// which a page can also measure (worker timing, allocation limits).
    fn build(platform: Platform, chrome_full_version: Option<&str>) -> Self {
        let (webgl_vendor, webgl_renderer) = platform_webgl(platform);
        let platform_version = platform_version(platform);
        let full = chrome_full_version.unwrap_or_default();
        Self {
            user_agent: chrome_full_version
                .map(|v| ua_for(platform, v))
                .unwrap_or_default(),
            platform,
            chrome_major: chrome_major_of(full).to_string(),
            chrome_full_version: full.to_string(),
            platform_version,
            timezone: catalog::host_timezone()
                .unwrap_or_else(|| catalog::machine_fallback_timezone().to_string()),
            languages: vec!["en-US".to_string(), "en".to_string()],
            webgl_vendor,
            webgl_renderer,
            noise_seed: random_noise_seed(),
            voices: default_voices_for(platform),
            media_devices: MediaDevicesSpec::for_platform(platform),
        }
    }

    /// Generate a random Windows or macOS identity for Chrome
    /// `chrome_full_version`: pass the version of the Chrome it will run on
    /// ([`Browser::version`](crate::Browser::version)), since a user agent
    /// older than the engine is a tell.
    pub fn random(chrome_full_version: &str) -> Self {
        // 30% Mac, 70% Windows (roughly matches desktop traffic).
        let platform = if fastrand::f64() < 0.3 {
            Platform::MacOS
        } else {
            Platform::Windows
        };
        Self::build(platform, Some(chrome_full_version))
    }

    /// Resolve a fingerprint for `user_agent`, or, without one, for this
    /// host's own platform. A random Windows/macOS identity on a Linux host
    /// contradicts what a page can measure (fonts, GPU, float behavior of the
    /// CPU); use [`Fingerprint::random`] to ask for one explicitly. Without a
    /// user agent the Chrome version is unknown: `user_agent`,
    /// `chrome_major` and `chrome_full_version` stay empty until a launch
    /// fills them from the browser it starts. A user agent that names no
    /// desktop Windows, macOS or Linux Chrome gets the host's platform; a
    /// launch refuses one.
    pub fn resolve(user_agent: Option<&str>, timezone: Option<&str>) -> Self {
        let mut fp = if let Some(ua) = user_agent {
            let platform = platform_of(ua).unwrap_or_else(native_platform);
            let mut fp = Self::build(platform, chrome_full_version_of(ua));
            fp.user_agent = ua.to_string();
            fp
        } else {
            Self::build(native_platform(), None)
        };
        if let Some(tz) = timezone {
            fp.timezone = tz.to_string();
        }
        fp
    }

    /// Resolves an identity for a browser profile, storing it beside the
    /// profile on first use. Explicit UA/timezone values are allowed only when
    /// they agree with an existing identity; silently changing either would
    /// defeat the point of a durable profile.
    pub fn resolve_for_profile(
        user_agent: Option<&str>,
        timezone: Option<&str>,
        profile_dir: Option<&Path>,
    ) -> io::Result<Self> {
        Self::resolve_for_launch(user_agent, None, timezone, profile_dir)
    }

    /// Like [`Fingerprint::resolve_for_profile`], but also takes the user
    /// agent detected from the installed Chrome. Only `configured_user_agent`
    /// must agree with a stored identity. A detected agent reflects the
    /// installed browser, so when Chrome updates, the stored identity keeps
    /// everything except its Chrome version, which follows the install.
    pub(crate) fn resolve_for_launch(
        configured_user_agent: Option<&str>,
        detected_version: Option<&str>,
        timezone: Option<&str>,
        profile_dir: Option<&Path>,
    ) -> io::Result<Self> {
        let fresh = || {
            if let Some(ua) = configured_user_agent {
                return Self::resolve(Some(ua), timezone);
            }
            let mut fp = Self::build(native_platform(), detected_version);
            if let Some(tz) = timezone {
                fp.timezone = tz.to_string();
            }
            fp
        };
        let Some(profile_dir) = profile_dir else {
            return Ok(fresh());
        };

        let path = profile_dir.join(PERSISTED_FINGERPRINT_FILE);
        if path.exists() {
            let contents = fs::read(&path)?;
            let mut fingerprint: Self = serde_json::from_slice(&contents).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "invalid persisted browser identity {}: {error}",
                        path.display()
                    ),
                )
            })?;
            if configured_user_agent.is_some_and(|ua| ua != fingerprint.user_agent) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "configured user agent conflicts with persisted browser identity",
                ));
            }
            if timezone.is_some_and(|tz| tz != fingerprint.timezone) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "configured timezone conflicts with persisted browser identity",
                ));
            }
            let mut changed = false;
            if configured_user_agent.is_none() {
                if let Some(version) = detected_version {
                    changed |= fingerprint.follow_chrome_version(version);
                }
            }
            // Identities stored before 0.11 could claim a software renderer,
            // which marks a headless host, or an Intel GPU next to an ARM
            // macOS architecture. Replace the renderer once.
            if is_software_renderer(&fingerprint.webgl_renderer)
                || !renderer_matches_platform(fingerprint.platform, &fingerprint.webgl_renderer)
            {
                (fingerprint.webgl_vendor, fingerprint.webgl_renderer) =
                    platform_webgl(fingerprint.platform);
                changed = true;
            }
            if changed {
                fingerprint.persist(profile_dir)?;
            }
            return Ok(fingerprint);
        }

        let fingerprint = fresh();
        fingerprint.persist(profile_dir)?;
        Ok(fingerprint)
    }

    /// Atomically stores this identity beside the profile, readable only by
    /// the owner.
    fn persist(&self, profile_dir: &Path) -> io::Result<()> {
        let encoded = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        crate::util::write_private(&profile_dir.join(PERSISTED_FINGERPRINT_FILE), &encoded)
    }

    /// Moves this identity to another Chrome full version, keeping the rest.
    /// Returns whether anything changed.
    pub(crate) fn follow_chrome_version(&mut self, full_version: &str) -> bool {
        let before = (self.user_agent.clone(), self.chrome_full_version.clone());
        self.user_agent = match chrome_full_version_of(&self.user_agent) {
            Some(claimed) => self.user_agent.replace(
                &format!("Chrome/{claimed}"),
                &format!("Chrome/{}", reduced_version(full_version)),
            ),
            None => ua_for(self.platform, full_version),
        };
        self.chrome_major = chrome_major_of(full_version).to_string();
        self.chrome_full_version = full_version.to_string();
        before != (self.user_agent.clone(), self.chrome_full_version.clone())
    }

    /// Whether a Linux identity claims an ARM CPU.
    fn is_linux_arm(&self) -> bool {
        self.platform == Platform::Linux && self.user_agent.contains("aarch64")
    }

    /// `navigator.platform` value consistent with this fingerprint.
    pub fn nav_platform(&self) -> &'static str {
        match self.platform {
            Platform::MacOS => "MacIntel",
            Platform::Windows => "Win32",
            Platform::Linux if self.is_linux_arm() => "Linux aarch64",
            Platform::Linux => "Linux x86_64",
        }
    }

    /// Client-hint `architecture` for the claimed platform. The macOS
    /// renderer catalog lists only Apple-silicon GPUs, so macOS claims are
    /// ARM; Linux follows the CPU named in the user agent.
    pub fn ch_architecture(&self) -> &'static str {
        match self.platform {
            // On a Mac host the CPU is measurable (NaN payloads, float
            // rounding), so report it; elsewhere macOS means Apple silicon.
            Platform::MacOS if native_platform() == Platform::MacOS => native_ch_architecture(),
            Platform::MacOS => "arm",
            Platform::Linux if self.is_linux_arm() => "arm",
            Platform::Windows | Platform::Linux => "x86",
        }
    }

    /// `Sec-CH-UA-Platform` value ("macOS" / "Windows").
    pub fn ch_platform(&self) -> &'static str {
        match self.platform {
            Platform::MacOS => "macOS",
            Platform::Windows => "Windows",
            Platform::Linux => "Linux",
        }
    }

    /// Client-hint brand list `(brand, version)` using the major version.
    pub fn ch_brands(&self) -> Vec<(String, String)> {
        self.greased_brands(&self.chrome_major, false)
    }

    /// Full-version brand list `(brand, full_version)` for
    /// `Sec-CH-UA-Full-Version-List`.
    pub fn ch_full_version_brands(&self) -> Vec<(String, String)> {
        self.greased_brands(&self.chrome_full_version, true)
    }

    /// Chrome's brand list for `version`: "Chromium", "Google Chrome" and a
    /// GREASE brand, whose spelling, version and position Chrome derives
    /// from its major version (`GenerateBrandVersionList` in Chromium's
    /// `components/embedder_support/user_agent_utils.cc`). A fixed list is
    /// right for one major only and wrong in every header after it.
    fn greased_brands(&self, version: &str, full: bool) -> Vec<(String, String)> {
        const CHARS: [&str; 11] = [" ", "(", ":", "-", ".", "/", ")", ";", "=", "?", "_"];
        const VERSIONS: [&str; 3] = ["8", "99", "24"];
        const ORDERS: [[usize; 3]; 6] = [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ];
        let seed: usize = self.chrome_major.parse().unwrap_or(0);
        let grease_brand = format!(
            "Not{}A{}Brand",
            CHARS[seed % CHARS.len()],
            CHARS[(seed + 1) % CHARS.len()]
        );
        let grease_version = VERSIONS[seed % VERSIONS.len()];
        let grease_version = if full {
            format!("{grease_version}.0.0.0")
        } else {
            grease_version.to_string()
        };
        let entries = [
            (grease_brand, grease_version),
            ("Chromium".to_string(), version.to_string()),
            ("Google Chrome".to_string(), version.to_string()),
        ];
        let order = ORDERS[seed % ORDERS.len()];
        let mut brands = vec![(String::new(), String::new()); 3];
        for (entry, slot) in entries.into_iter().zip(order) {
            if let Some(place) = brands.get_mut(slot) {
                *place = entry;
            }
        }
        brands
    }
}

/// The platform a desktop Chrome user agent names, if it names one eoka can
/// claim. Android, iOS and `ChromeOS` agents name none: their Chrome differs
/// in ways a desktop browser can't fake (touch, screen, client hints).
fn platform_of(user_agent: &str) -> Option<Platform> {
    if user_agent.contains("Android")
        || user_agent.contains("CrOS")
        || user_agent.contains("iPhone")
        || user_agent.contains("iPad")
    {
        None
    } else if user_agent.contains("Windows NT") {
        Some(Platform::Windows)
    } else if user_agent.contains("Macintosh") {
        Some(Platform::MacOS)
    } else if user_agent.contains("X11; Linux") || user_agent.contains("X11; Ubuntu") {
        Some(Platform::Linux)
    } else {
        None
    }
}

/// Refuses a configured user agent that a desktop Chrome can't claim: one
/// that names no Windows, macOS or Linux platform, or no Chrome version.
pub(crate) fn check_user_agent(user_agent: &str) -> crate::Result<()> {
    if platform_of(user_agent).is_none() {
        return Err(crate::Error::invalid_argument(format!(
            "Stealth::user_agent must name desktop Windows, macOS or Linux Chrome (Android, iOS and ChromeOS agents can't be claimed by a desktop browser): {user_agent}"
        )));
    }
    if chrome_full_version_of(user_agent).is_none() {
        return Err(crate::Error::invalid_argument(format!(
            "Stealth::user_agent names no Chrome/<version>: {user_agent}"
        )));
    }
    Ok(())
}

/// The full Chrome version in a user agent, e.g. `156.0.8078.80`.
fn chrome_full_version_of(user_agent: &str) -> Option<&str> {
    user_agent
        .split("Chrome/")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .filter(|version| !version.is_empty())
}

/// A full version as Chrome's reduced user agent shows it: `156.0.0.0`.
fn reduced_version(full_version: &str) -> String {
    format!("{}.0.0.0", chrome_major_of(full_version))
}

/// The major version of a full Chrome version, e.g. `156`.
fn chrome_major_of(full_version: &str) -> &str {
    full_version.split('.').next().unwrap_or(full_version)
}

/// Whether the renderer is one the platform's catalog could have produced.
fn renderer_matches_platform(platform: Platform, renderer: &str) -> bool {
    platform != Platform::MacOS || renderer.starts_with("ANGLE (Apple,")
}

/// Whether a WebGL renderer string names a CPU rasterizer.
fn is_software_renderer(renderer: &str) -> bool {
    renderer.contains("SwiftShader") || renderer.contains("llvmpipe")
}

/// The screen edge a desktop's panel takes, as `(top, bottom)` CSS pixels:
/// GNOME's top bar, the Windows 11 taskbar, the macOS menu bar. A screen
/// whose available area equals its size marks a headless or kiosk session.
pub(crate) fn work_area_insets(platform: Platform) -> (u32, u32) {
    match platform {
        Platform::Linux => (32, 0),
        Platform::Windows => (0, 48),
        Platform::MacOS => (25, 0),
    }
}

fn random_noise_seed() -> u32 {
    fastrand::u32(1..=u32::MAX)
}

/// `navigator.platform` of Chrome on this host.
pub(crate) fn host_nav_platform() -> &'static str {
    match native_platform() {
        Platform::MacOS => "MacIntel",
        Platform::Windows => "Win32",
        Platform::Linux if native_linux_arch() == "aarch64" => "Linux aarch64",
        Platform::Linux => "Linux x86_64",
    }
}

pub(crate) fn native_platform() -> Platform {
    #[cfg(target_os = "macos")]
    {
        Platform::MacOS
    }
    #[cfg(target_os = "windows")]
    {
        Platform::Windows
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        Platform::Linux
    }
}

fn native_ch_architecture() -> &'static str {
    #[cfg(target_arch = "aarch64")]
    {
        "arm"
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        "x86"
    }
}

fn native_linux_arch() -> &'static str {
    #[cfg(target_arch = "aarch64")]
    {
        "aarch64"
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        "x86_64"
    }
}

#[cfg(test)]
mod tests;
