use super::catalog::*;
use super::*;

#[test]
fn test_fingerprint_random_is_consistent() {
    for _ in 0..50 {
        let fp = Fingerprint::random("156.0.8078.80");
        assert!(fp.user_agent.contains("Chrome/156.0.0.0"));
        match fp.platform {
            Platform::MacOS => {
                assert!(fp.user_agent.contains("Macintosh"));
                assert_eq!(fp.nav_platform(), "MacIntel");
                assert_eq!(fp.ch_platform(), "macOS");
                // Chrome freezes the macOS UA token at 10_15_7.
                assert!(fp.user_agent.contains("Mac OS X 10_15_7"));
            }
            Platform::Windows => {
                assert!(fp.user_agent.contains("Windows NT 10.0"));
                assert_eq!(fp.nav_platform(), "Win32");
                assert_eq!(fp.ch_platform(), "Windows");
            }
            Platform::Linux => {
                unreachable!("random profiles currently target macOS or Windows")
            }
        }
        assert_eq!(fp.chrome_full_version, "156.0.8078.80");
        assert!(fp.chrome_full_version.starts_with(&fp.chrome_major));
    }
}

#[test]
fn test_resolve_respects_pinned_ua() {
    let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.7312.86 Safari/537.36";
    let fp = Fingerprint::resolve(Some(ua), None);
    assert_eq!(fp.user_agent, ua);
    assert_eq!(fp.platform, Platform::Windows);
    assert_eq!(fp.chrome_major, "140");
    assert_eq!(fp.nav_platform(), "Win32");
}

// Coherence matrix: whatever the claimed platform, every platform-derived
// surface must agree: architecture, voices, devices.
#[test]
fn test_platform_surfaces_are_coherent() {
    let cases = [
        (
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.7312.86 Safari/537.36",
            "x86",
            "Microsoft David",
        ),
        (
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.7312.86 Safari/537.36",
            "arm",
            "Alex",
        ),
        (
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.7312.86 Safari/537.36",
            "x86",
            "",
        ),
    ];
    for seed in 0..64 {
        fastrand::seed(seed);
        for (ua, architecture, expected_voice) in cases {
            let fp = Fingerprint::resolve(Some(ua), None);
            assert_eq!(fp.ch_architecture(), architecture);
            // Chrome on Linux reports no platform version; the others do.
            assert_eq!(fp.platform_version.is_empty(), expected_voice.is_empty());

            if expected_voice.is_empty() {
                assert!(fp.voices.is_empty(), "Linux claims must have no voices");
            } else {
                assert!(
                    fp.voices.iter().any(|v| v.name.starts_with(expected_voice)),
                    "voices must match the claimed platform (expected {expected_voice})"
                );
            }

            let kinds = fp.media_devices.kinds();
            assert!(kinds.contains(&"audioinput") && kinds.contains(&"audiooutput"));
        }
    }
}

#[test]
fn test_native_chrome_user_agent_uses_supplied_version() {
    let ua = Fingerprint::native_chrome_user_agent("150.0.7871.182").unwrap();
    assert!(ua.contains("Chrome/150.0.0.0"), "{ua}");
    assert!(Fingerprint::native_chrome_user_agent("not-a-version").is_none());
}

fn temp_profile() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "eoka-fingerprint-test-{}-{}",
        std::process::id(),
        fastrand::u64(..)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn test_profile_identity_is_stable_across_launches() {
    let dir = temp_profile();
    let first =
        Fingerprint::resolve_for_profile(None, Some("America/Los_Angeles"), Some(&dir)).unwrap();
    let second =
        Fingerprint::resolve_for_profile(None, Some("America/Los_Angeles"), Some(&dir)).unwrap();
    assert_eq!(first.user_agent, second.user_agent);
    assert_eq!(first.webgl_renderer, second.webgl_renderer);
    assert_eq!(first.noise_seed, second.noise_seed);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn test_profile_identity_rejects_conflicting_user_agent() {
    let dir = temp_profile();
    Fingerprint::resolve_for_profile(Some("Mozilla/5.0 first"), None, Some(&dir)).unwrap();
    assert!(
        Fingerprint::resolve_for_profile(Some("Mozilla/5.0 second"), None, Some(&dir)).is_err()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

// Over many samples, every random fingerprint must be internally coherent:
// the platform, UA string, nav_platform, ch_platform, and Chrome version
// fields all agree with one another.
#[test]
fn test_random_is_internally_coherent_over_samples() {
    for _ in 0..200 {
        let fp = Fingerprint::random("156.0.8078.80");
        match fp.platform {
            Platform::MacOS => {
                assert!(
                    fp.user_agent.contains("Macintosh"),
                    "mac UA missing Macintosh: {}",
                    fp.user_agent
                );
                assert!(
                    fp.user_agent.contains("Mac OS X 10_15_7"),
                    "mac UA missing frozen OS token: {}",
                    fp.user_agent
                );
                assert_eq!(fp.nav_platform(), "MacIntel");
                assert_eq!(fp.ch_platform(), "macOS");
            }
            Platform::Windows => {
                assert!(
                    fp.user_agent.contains("Windows NT 10.0"),
                    "windows UA missing NT token: {}",
                    fp.user_agent
                );
                assert_eq!(fp.nav_platform(), "Win32");
                assert_eq!(fp.ch_platform(), "Windows");
            }
            Platform::Linux => {
                unreachable!("random profiles currently target macOS or Windows")
            }
        }
        // Like Chrome's reduced user agent, the UA names only the major
        // version; the full version is for client hints.
        assert!(
            fp.user_agent
                .contains(&format!("Chrome/{}.0.0.0 ", fp.chrome_major)),
            "UA is not reduced to major {}: {}",
            fp.chrome_major,
            fp.user_agent
        );
        assert!(
            fp.chrome_full_version.starts_with(&fp.chrome_major),
            "full version {} does not start with major {}",
            fp.chrome_full_version,
            fp.chrome_major
        );
    }
}

#[test]
fn test_resolve_windows_ua_is_coherent() {
    let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.7312.86 Safari/537.36";
    let fp = Fingerprint::resolve(Some(ua), None);
    assert_eq!(fp.platform, Platform::Windows);
    assert_eq!(fp.chrome_major, "140");
    assert_eq!(fp.user_agent, ua, "explicit UA must be preserved verbatim");
    assert!(
        WEBGL_RENDERERS_WINDOWS.contains(&fp.webgl_renderer.as_str()),
        "windows fp got non-windows renderer: {}",
        fp.webgl_renderer
    );
}

#[test]
fn test_resolve_mac_ua_is_coherent() {
    let ua = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.7312.86 Safari/537.36";
    let fp = Fingerprint::resolve(Some(ua), None);
    assert_eq!(fp.platform, Platform::MacOS);
    assert_eq!(fp.chrome_major, "140");
    assert_eq!(fp.user_agent, ua, "explicit UA must be preserved verbatim");
    assert_eq!(fp.nav_platform(), "MacIntel");
    assert!(
        WEBGL_RENDERERS_MAC.contains(&fp.webgl_renderer.as_str()),
        "mac fp got non-mac renderer: {}",
        fp.webgl_renderer
    );
}

#[test]
fn test_resolve_linux_ua_is_coherent() {
    let ua = "Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/150.0.7871.186 Safari/537.36";
    let fp = Fingerprint::resolve(Some(ua), Some("America/Los_Angeles"));
    assert_eq!(fp.platform, Platform::Linux);
    // Chrome on ARM Linux reports its real CPU in navigator.platform.
    assert_eq!(fp.nav_platform(), "Linux aarch64");
    assert_eq!(fp.ch_platform(), "Linux");
    assert_eq!(fp.timezone, "America/Los_Angeles");
    assert!(WEBGL_RENDERERS_LINUX.contains(&fp.webgl_renderer.as_str()));
}

#[test]
fn test_resolve_applies_timezone() {
    let fp = Fingerprint::resolve(None, Some("Asia/Tokyo"));
    assert_eq!(fp.timezone, "Asia/Tokyo");
}

#[test]
fn test_ch_full_version_brands_shape() {
    let fp = Fingerprint::resolve(
        Some("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.7312.86 Safari/537.36"),
        None,
    );
    let brands = fp.ch_full_version_brands();
    assert_eq!(brands.len(), 3);
    assert!(
        brands.contains(&("Google Chrome".to_string(), "140.0.7312.86".to_string())),
        "ch_full_version_brands must include Google Chrome with full version: {brands:?}"
    );
    assert!(
        brands
            .iter()
            .any(|(b, v)| b.starts_with("Not") && b.ends_with("Brand") && v.ends_with(".0.0.0")),
        "ch_full_version_brands must include a GREASE entry: {brands:?}"
    );
}

#[test]
fn test_webgl_catalog_has_no_software_renderers() {
    for renderer in WEBGL_RENDERERS_MAC
        .iter()
        .chain(WEBGL_RENDERERS_WINDOWS)
        .chain(WEBGL_RENDERERS_LINUX)
    {
        assert!(!is_software_renderer(renderer), "{renderer}");
        assert!(renderer.starts_with("ANGLE ("), "{renderer}");
    }
}

#[test]
fn test_webgl_vendor_matches_renderer() {
    assert_eq!(
        webgl_vendor_for("ANGLE (Intel, Mesa Intel(R) UHD Graphics 630 (CFL GT2), OpenGL 4.6)"),
        "Google Inc. (Intel)"
    );
    assert_eq!(
        webgl_vendor_for(
            "ANGLE (NVIDIA Corporation, NVIDIA GeForce RTX 3060/PCIe/SSE2, OpenGL 4.5.0)"
        ),
        "Google Inc. (NVIDIA Corporation)"
    );
    for platform in [Platform::MacOS, Platform::Windows, Platform::Linux] {
        for _ in 0..50 {
            let fp = Fingerprint::build(platform, Some("140.0.7312.86"));
            let vendor = fp
                .webgl_vendor
                .strip_prefix("Google Inc. (")
                .and_then(|vendor| vendor.strip_suffix(')'))
                .unwrap();
            assert!(
                fp.webgl_renderer.starts_with(&format!("ANGLE ({vendor},")),
                "{} vs {}",
                fp.webgl_vendor,
                fp.webgl_renderer
            );
        }
    }
}

// Identities written before 0.20 carry fonts, screen size and color depth.
// Those keys are ignored, and the rest of the identity is kept.
#[test]
fn test_identity_from_0_19_still_loads() {
    let dir = temp_profile();
    let stored = Fingerprint::random("156.0.8078.80");
    let mut old = serde_json::to_value(&stored).unwrap();
    let fields = old.as_object_mut().unwrap();
    fields.insert("screen_width".into(), 1920.into());
    fields.insert("screen_height".into(), 1080.into());
    fields.insert("color_depth".into(), 24.into());
    fields.insert("fonts".into(), serde_json::json!(["Arial"]));
    std::fs::write(
        dir.join(PERSISTED_FINGERPRINT_FILE),
        serde_json::to_vec(&old).unwrap(),
    )
    .unwrap();

    let loaded = Fingerprint::resolve_for_profile(None, None, Some(&dir)).unwrap();
    assert_eq!(loaded.user_agent, stored.user_agent);
    assert_eq!(loaded.noise_seed, stored.noise_seed);
    assert_eq!(loaded.webgl_renderer, stored.webgl_renderer);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn test_persisted_software_renderer_is_replaced_once() {
    let dir = temp_profile();
    let ua = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/150.0.7871.182 Safari/537.36";
    let mut stored = Fingerprint::resolve(Some(ua), None);
    stored.webgl_vendor = "Google Inc. (Google)".into();
    stored.webgl_renderer =
        "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (LLVM 16.0.0) (0x0000C0DE)), SwiftShader driver)".into();
    stored.persist(&dir).unwrap();

    let first = Fingerprint::resolve_for_profile(Some(ua), None, Some(&dir)).unwrap();
    assert!(WEBGL_RENDERERS_LINUX.contains(&first.webgl_renderer.as_str()));
    assert_eq!(first.webgl_vendor, webgl_vendor_for(&first.webgl_renderer));
    // Everything else about the identity is kept.
    assert_eq!(first.noise_seed, stored.noise_seed);
    assert_eq!(first.timezone, stored.timezone);

    let second = Fingerprint::resolve_for_profile(Some(ua), None, Some(&dir)).unwrap();
    assert_eq!(first.webgl_renderer, second.webgl_renderer);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn test_profile_identity_follows_detected_chrome_update() {
    let dir = temp_profile();
    let first =
        Fingerprint::resolve_for_launch(None, Some("155.0.8059.39"), None, Some(&dir)).unwrap();
    let second =
        Fingerprint::resolve_for_launch(None, Some("156.0.8078.80"), None, Some(&dir)).unwrap();
    assert!(
        second.user_agent.contains("Chrome/156.0.0.0"),
        "{}",
        second.user_agent
    );
    assert_eq!(second.chrome_major, "156");
    assert_eq!(second.chrome_full_version, "156.0.8078.80");
    assert_eq!(second.noise_seed, first.noise_seed);
    assert_eq!(second.webgl_renderer, first.webgl_renderer);
    // The update is stored, not recomputed on every launch.
    let third = Fingerprint::resolve_for_profile(None, None, Some(&dir)).unwrap();
    assert_eq!(third.chrome_full_version, "156.0.8078.80");
    // An explicitly configured agent must still agree with the stored one.
    let other = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/155.0.0.0 Safari/537.36";
    assert!(
        Fingerprint::resolve_for_launch(Some(other), Some("156.0.8078.80"), None, Some(&dir))
            .is_err()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn test_mac_identities_claim_only_apple_silicon() {
    for renderer in WEBGL_RENDERERS_MAC {
        assert!(renderer.starts_with("ANGLE (Apple,"), "{renderer}");
    }
    for _ in 0..50 {
        let fp = Fingerprint::build(Platform::MacOS, Some("156.0.8078.80"));
        assert_eq!(fp.ch_architecture(), "arm");
        assert_eq!(fp.webgl_vendor, "Google Inc. (Apple)");
    }
}

#[test]
fn test_persisted_mac_intel_renderer_is_replaced() {
    let dir = temp_profile();
    let ua = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/150.0.7871.182 Safari/537.36";
    let mut stored = Fingerprint::resolve(Some(ua), None);
    stored.webgl_vendor = "Google Inc. (Intel)".into();
    stored.webgl_renderer = "ANGLE (Intel, Intel UHD Graphics 630, OpenGL 4.1)".into();
    stored.persist(&dir).unwrap();
    let loaded = Fingerprint::resolve_for_profile(Some(ua), None, Some(&dir)).unwrap();
    assert!(loaded.webgl_renderer.starts_with("ANGLE (Apple,"));
    assert_eq!(loaded.noise_seed, stored.noise_seed);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn test_linux_arm_identity_is_coherent() {
    let ua = "Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.8078.80 Safari/537.36";
    let fp = Fingerprint::resolve(Some(ua), None);
    assert_eq!(fp.ch_architecture(), "arm");
    assert_eq!(fp.nav_platform(), "Linux aarch64");
    let x86 = Fingerprint::resolve(Some(&ua.replace("aarch64", "x86_64")), None);
    assert_eq!(x86.ch_architecture(), "x86");
    assert_eq!(x86.nav_platform(), "Linux x86_64");
}

#[cfg(unix)]
#[test]
fn test_persisted_identity_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_profile();
    Fingerprint::resolve_for_profile(None, None, Some(&dir)).unwrap();
    let mode = std::fs::metadata(dir.join(PERSISTED_FINGERPRINT_FILE))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

// Chrome derives the GREASE brand's spelling, version and the brand order
// from its major version. Real headers: Chrome 120 sent
// `"Not_A Brand";v="8", "Chromium";v="120", "Google Chrome";v="120"` and
// Chrome 124 `"Chromium";v="124", "Google Chrome";v="124", "Not-A.Brand";v="99"`;
// Chrome for Testing 156 reports `Not:A-Brand` 8 first.
#[test]
fn brands_follow_chromes_grease_for_each_major() {
    let brands = |version: &str| {
        Fingerprint::random(version)
            .ch_brands()
            .into_iter()
            .map(|(brand, version)| format!("{brand}/{version}"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        brands("120.0.6099.109"),
        ["Not_A Brand/8", "Chromium/120", "Google Chrome/120"]
    );
    assert_eq!(
        brands("124.0.6367.60"),
        ["Chromium/124", "Google Chrome/124", "Not-A.Brand/99"]
    );
    assert_eq!(brands("156.0.8078.80")[0], "Not:A-Brand/8");
    let full = Fingerprint::random("124.0.6367.60").ch_full_version_brands();
    assert_eq!(full[2], ("Not-A.Brand".to_string(), "99.0.0.0".to_string()));
    assert_eq!(
        full[0],
        ("Chromium".to_string(), "124.0.6367.60".to_string())
    );
}

// An Android agent named desktop Linux and a ChromeOS one Windows: a launch
// now refuses agents a desktop Chrome can't claim.
#[test]
fn only_desktop_chrome_agents_can_be_claimed() {
    for ua in [
        "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Mobile Safari/537.36",
        "Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36",
        "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/156.0 Mobile/15E148 Safari/604.1",
    ] {
        assert!(check_user_agent(ua).is_err(), "{ua}");
        assert_eq!(Fingerprint::resolve(Some(ua), None).platform, native_platform(), "{ua}");
    }
    for (ua, platform) in [
        ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36", Platform::Windows),
        ("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36", Platform::MacOS),
        ("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36", Platform::Linux),
    ] {
        assert!(check_user_agent(ua).is_ok(), "{ua}");
        assert_eq!(Fingerprint::resolve(Some(ua), None).platform, platform);
    }
    // A desktop platform but no Chrome version.
    assert!(check_user_agent(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0"
    )
    .is_err());
}

// Without a user agent the Chrome version is unknown until a browser reports
// it; no version is made up (a catalog of old releases claimed Chrome 133-150
// on a 156 engine).
// Regression: the UA carried Chrome's full version (Chrome/156.0.8078.80),
// but Chrome reduces its own to Chrome/156.0.0.0, even with eoka's
// --user-agent on plain launches, so plain and stealth agreed on a UA no
// real Chrome sends. A stored identity is moved to the reduced form.
#[test]
fn user_agents_carry_only_the_major_version() {
    let mut stored = Fingerprint::random("156.0.8078.80");
    stored.user_agent = stored.user_agent.replace("156.0.0.0", "156.0.8078.80");
    assert!(stored.follow_chrome_version("156.0.8078.80"));
    assert!(stored.user_agent.contains("Chrome/156.0.0.0 "));
    assert!(!stored.follow_chrome_version("156.0.8078.80"));
    assert_eq!(stored.chrome_full_version, "156.0.8078.80");
    assert!(stored
        .ch_full_version_brands()
        .iter()
        .any(|(_, version)| version == "156.0.8078.80"));
}

#[test]
fn an_unknown_chrome_version_stays_unknown_until_followed() {
    let mut fp = Fingerprint::resolve(None, None);
    assert_eq!(fp.user_agent, "");
    assert_eq!(fp.chrome_full_version, "");
    assert!(fp.follow_chrome_version("158.0.8100.4"));
    assert!(
        fp.user_agent.contains("Chrome/158.0.0.0"),
        "{}",
        fp.user_agent
    );
    assert_eq!(fp.chrome_major, "158");
    assert!(!fp.follow_chrome_version("158.0.8100.4"));
}

#[test]
fn only_regional_zones_stand_in_for_the_host() {
    for zone in [
        "America/Los_Angeles",
        "Europe/Berlin",
        "America/Argentina/Buenos_Aires",
    ] {
        assert!(is_regional_timezone(zone), "{zone}");
    }
    for zone in [
        "UTC",
        "Etc/UTC",
        "Etc/GMT+5",
        "America/",
        "",
        "../etc/passwd",
        "Europe/Ber lin",
    ] {
        assert!(!is_regional_timezone(zone), "{zone:?}");
    }
}

#[test]
fn default_timezone_is_the_host_zone_or_a_us_zone() {
    // Every identity speaks en-US, so a fallback zone outside the US (the old
    // pool had Tokyo and Moscow) disagrees with the languages and the IP.
    for _ in 0..50 {
        let zone = Fingerprint::random("156.0.8078.80").timezone;
        match host_timezone() {
            Some(host) => assert_eq!(zone, host),
            None => assert!(FALLBACK_TIMEZONES.contains(&zone.as_str()), "{zone}"),
        }
    }
}

#[test]
fn an_identity_without_a_user_agent_claims_the_host_platform() {
    // A Windows or macOS claim from a Linux host is the classic cloud
    // stealth tell: fonts, GPU and CPU float behavior all name the host.
    for _ in 0..20 {
        let fp = Fingerprint::resolve(None, None);
        assert_eq!(fp.platform, native_platform());
    }
}
