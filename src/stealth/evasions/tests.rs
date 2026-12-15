//! Script assembly: which patches each config installs and how values are
//! filled. What the patches do in Chrome (native stacks, no own properties,
//! nothing a page can hook) is checked against plain Chrome in
//! `tests/integration/stealth.rs`, since only a browser can tell.

use super::*;
use crate::stealth::MediaDevicesSpec;

const WINDOWS_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.8078.80 Safari/537.36";
const MAC_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.8078.80 Safari/537.36";
const LINUX_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.8078.80 Safari/537.36";

fn every_config() -> Vec<Stealth> {
    let mut configs = Vec::new();
    for fingerprint_spoofing in [false, true] {
        for fingerprint_noise in [false, true] {
            configs.push(Stealth {
                fingerprint_spoofing,
                fingerprint_noise,
                ..Stealth::default()
            });
        }
    }
    configs
}

#[test]
fn every_placeholder_is_filled() {
    for ua in [None, Some(WINDOWS_UA), Some(MAC_UA), Some(LINUX_UA)] {
        let fp = Fingerprint::resolve(ua, None);
        for config in every_config() {
            for script in [
                build_evasion_script_for(&config, &fp),
                build_worker_evasion_script(&config, &fp),
            ] {
                assert!(!script.contains("__EOKA_"), "{ua:?} {config:?}");
            }
        }
    }
}

// Removed evasions must not come back. Chrome 154+ reports webdriver,
// window.chrome, performance entry types and Notification.permission
// natively. matchMedia was wrapped to report an impossible
// prefers-reduced-motion pair. Timezone is native
// (Emulation.setTimezoneOverride) and WebRTC is a launch flag. The document
// proxy and request beacon were themselves tells, and stock
// `document.fonts.check` answers true for every unregistered family, so a
// hook answering false was the tell. The battery, keyboard and Bluetooth
// patches only replaced what desktop Chrome already reports (or, for
// Bluetooth, an interface Linux Chrome lacks) with fakes a page could tell
// apart. Platform comes from `Emulation.setUserAgentOverride`, and touch
// points, memory and CPU count are the host's, which a page can measure.
#[test]
fn removed_evasions_stay_removed() {
    for config in every_config() {
        let script =
            build_evasion_script_for(&config, &Fingerprint::resolve(Some(WINDOWS_UA), None));
        for gone in [
            "webdriver",
            "window.chrome",
            "supportedEntryTypes",
            "Notification",
            "matchMedia",
            "getTimezoneOffset",
            "DateTimeFormat",
            "RTCPeerConnection",
            "documentProxy",
            "__eoka_pending_requests",
            "FontFaceSet",
            "'vendor'",
            "getBattery",
            "getLayoutMap",
            "bluetooth",
            "'platform'",
            "maxTouchPoints",
            "deviceMemory",
            "hardwareConcurrency",
        ] {
            assert!(!script.contains(gone), "{gone} must not be patched");
        }
    }
}

/// Whether `script` patches `member` (patch calls name the member quoted).
fn patches(script: &str, member: &str) -> bool {
    script.contains(&format!("'{member}'"))
}

#[test]
fn spoofing_and_noise_gate_their_patches() {
    // A Windows identity: its WebGL patch is left out on no host.
    let fp = Fingerprint::resolve(Some(WINDOWS_UA), None);
    for config in every_config() {
        let page = build_evasion_script_for(&config, &fp);
        let worker = build_worker_evasion_script(&config, &fp);
        for script in [&page, &worker] {
            assert_eq!(patches(script, "getParameter"), config.fingerprint_spoofing);
            assert_eq!(patches(script, "getImageData"), config.fingerprint_noise);
            assert_eq!(patches(script, "convertToBlob"), config.fingerprint_noise);
            assert!(patches(script, "languages"));
        }
        assert_eq!(patches(&page, "getChannelData"), config.fingerprint_noise);
        assert!(!patches(&worker, "getChannelData"));
        assert!(patches(&page, "enumerateDevices"));
        assert!(!patches(&worker, "enumerateDevices"));
    }
}

/// A Mac's Chrome reports its own GPU, so a Mac identity on a Mac keeps the
/// native `getParameter`; everywhere else spoofing patches it.
#[test]
fn webgl_patch_is_left_out_for_a_mac_on_a_mac() {
    let fp = Fingerprint::resolve(None, None);
    let config = Stealth::default();
    assert!(config.fingerprint_spoofing);
    let on_mac = cfg!(target_os = "macos");
    for script in [
        build_evasion_script_for(&config, &fp),
        build_worker_evasion_script(&config, &fp),
    ] {
        assert_eq!(patches(&script, "getParameter"), !on_mac);
    }
}

// Pages and workers run the same navigator script with the same values, so a
// worker cannot contradict its page.
#[test]
fn worker_and_page_share_navigator_values() {
    let fp = Fingerprint::resolve(Some(WINDOWS_UA), None);
    let config = Stealth::default();
    let navigator = fill_placeholders(NAVIGATOR_PROPS_EVASION, &fp);
    assert!(build_evasion_script_for(&config, &fp).contains(&navigator));
    assert!(build_worker_evasion_script(&config, &fp).contains(&navigator));
}

// The prelude tells its own stack frames from the page's by the script's
// name, so every script carries one, the same for one identity and
// different between identities.
#[test]
fn scripts_carry_a_source_url_per_identity() {
    let a = Fingerprint::resolve(None, None);
    let mut b = a.clone();
    b.noise_seed = a.noise_seed.wrapping_add(1);
    let config = Stealth::default();
    let name = |script: &str| {
        script
            .rsplit_once("//# sourceURL=")
            .map(|(_, name)| name.trim().to_string())
            .expect("sourceURL")
    };
    let page = build_evasion_script_for(&config, &a);
    assert_eq!(name(&page), name(&build_worker_evasion_script(&config, &a)));
    assert_ne!(name(&page), name(&build_evasion_script_for(&config, &b)));
    assert!(page.starts_with("(function(){"));
}

#[test]
fn config_values_are_js_escaped() {
    let mut fp = Fingerprint::resolve(None, None);
    fp.languages = vec!["Foo'Bar".into()];
    let script = build_evasion_script_for(&Stealth::default(), &fp);
    assert!(script.contains(r"() => 'Foo\'Bar'"));
    assert!(script.contains(r#"Object.freeze(["Foo'Bar"])"#));
    assert!(!script.contains("'Foo'Bar'"));
}

// Voices are filled only for a platform whose Chrome has them; Linux Chrome
// has none, so a Linux identity passes the host's list through.
#[test]
fn voices_match_the_platform() {
    let names = |ua: &str| -> Vec<String> {
        Fingerprint::resolve(Some(ua), None)
            .voices
            .into_iter()
            .map(|voice| voice.name)
            .collect()
    };
    assert!(names(LINUX_UA).is_empty());
    let mac = names(MAC_UA);
    assert!(mac.iter().any(|name| name == "Alex"));
    assert!(!mac.iter().any(|name| name.starts_with("Microsoft")));
    let windows = names(WINDOWS_UA);
    assert!(windows
        .iter()
        .any(|name| name.starts_with("Microsoft David")));
    assert!(!windows.iter().any(|name| name == "Alex"));
}

// Before a capture permission Chrome lists at most one device of each kind,
// microphones first, then cameras, then speakers.
#[test]
fn media_device_kinds_follow_chrome_order() {
    let spec = MediaDevicesSpec {
        audio_inputs: 2,
        audio_outputs: 3,
        video_inputs: 1,
    };
    assert_eq!(spec.kinds(), ["audioinput", "videoinput", "audiooutput"]);
    let no_camera = MediaDevicesSpec {
        video_inputs: 0,
        ..MediaDevicesSpec::default()
    };
    assert_eq!(no_camera.kinds(), ["audioinput", "audiooutput"]);
}

// '\0' becomes the hex escape \x00, never octal \0, which a following digit
// would turn into a different octal escape.
#[test]
fn test_escape_js_string() {
    for (input, escaped) in [
        ("hello", "hello"),
        ("it's", "it\\'s"),
        ("\"", "\\\""),
        ("`", "\\`"),
        ("back\\slash", "back\\\\slash"),
        ("line1\nline2", "line1\\nline2"),
        ("\r", "\\r"),
        ("${var}", "\\${var}"),
        ("$ {", "$ {"),
        ("a\0b", "a\\x00b"),
        ("a\u{0}1", "a\\x001"),
        ("a\u{2028}b", "a\\u2028b"),
        ("a\u{2029}b", "a\\u2029b"),
    ] {
        assert_eq!(escape_js_string(input), escaped, "{input:?}");
    }
}
