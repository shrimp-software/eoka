//! Evasion scripts to bypass bot detection
//!
//! These scripts are injected before any page content loads to patch
//! detectable browser properties.

use crate::stealth::fingerprint::Fingerprint;
use crate::Stealth;

/// Prelude: cached natives, error-stack scrubbing (`_eoka_guard`), native
/// `toString` for replacements (`_eoka_proxy`), the prototype patch helpers
/// (`_eoka_patchMethod`/`_eoka_patchGetter`), fakes of native interfaces
/// (`_eoka_fake`/`_eoka_answerFor`) and the noise functions.
pub(crate) const NATIVE_TOSTRING_EVASION: &str =
    include_str!("evasions/scripts/native_tostring.js");

/// `navigator.languages`/`language` from the fingerprint, for pages and
/// dedicated workers alike.
pub(crate) const NAVIGATOR_PROPS_EVASION: &str =
    include_str!("evasions/scripts/navigator_props.js");

/// A worker's `navigator.platform` when the identity claims another
/// platform than the host's (`__EOKA_WORKER_PLATFORM__`, JSON or null).
pub(crate) const WORKER_PLATFORM_EVASION: &str =
    include_str!("evasions/scripts/worker_platform.js");

/// WebGL vendor/renderer spoof, gated by `Stealth::fingerprint_spoofing`.
pub(crate) const WEBGL_EVASION: &str = include_str!("evasions/scripts/webgl.js");

/// Canvas readback/export noise, gated by `Stealth::fingerprint_noise`.
pub(crate) const CANVAS_EVASION: &str = include_str!("evasions/scripts/canvas.js");

/// Audio buffer noise, gated by `Stealth::fingerprint_noise`.
pub(crate) const AUDIO_EVASION: &str = include_str!("evasions/scripts/audio.js");

/// Speech voices for a Windows/macOS identity on a host without voices
/// (`__EOKA_SPEECH_VOICES__`, JSON).
pub(crate) const SPEECH_EVASION: &str = include_str!("evasions/scripts/speech.js");

/// Media devices on a host without any: one device of each kind the identity
/// has (`__EOKA_MEDIA_DEVICE_KINDS__`, JSON), as Chrome lists them before a
/// capture permission.
pub(crate) const MEDIA_DEVICES_EVASION: &str = include_str!("evasions/scripts/media_devices.js");

/// A desktop panel's share of the screen (`__EOKA_WORK_AREA__`, JSON
/// `[top, bottom]`), so the available area is smaller than the screen.
pub(crate) const SCREEN_EVASION: &str = include_str!("evasions/scripts/screen.js");

/// Build the complete evasion script for the given config and fingerprint.
pub fn build_evasion_script_for(stealth: &Stealth, fp: &Fingerprint) -> String {
    let mut scripts = vec![
        NATIVE_TOSTRING_EVASION, // must be first: defines the _eoka_* helpers
        NAVIGATOR_PROPS_EVASION,
        SPEECH_EVASION,
        MEDIA_DEVICES_EVASION,
        SCREEN_EVASION,
    ];

    if stealth.fingerprint_spoofing {
        scripts.push(WEBGL_EVASION);
    }
    if stealth.fingerprint_noise {
        scripts.extend([CANVAS_EVASION, AUDIO_EVASION]);
    }

    let skip = std::env::var("EOKA_EXP_SKIP").unwrap_or_default();
    if skip == "all" {
        return String::new();
    }
    let named = [
        ("speech", SPEECH_EVASION),
        ("media", MEDIA_DEVICES_EVASION),
        ("screen", SCREEN_EVASION),
        ("webgl", WEBGL_EVASION),
        ("navprops", NAVIGATOR_PROPS_EVASION),
    ];
    scripts.retain(|s| {
        !named
            .iter()
            .any(|(n, src)| std::ptr::eq(*s, *src) && skip.split(',').any(|k| k == *n))
    });
    assemble(&scripts, fp)
}

/// The evasions that apply inside a dedicated worker: the shared prelude,
/// `WorkerNavigator` values and (when enabled) the WebGL identity and canvas
/// noise on `OffscreenCanvas`.
pub(crate) fn build_worker_evasion_script(stealth: &Stealth, fp: &Fingerprint) -> String {
    if std::env::var("EOKA_EXP_SKIP").is_ok_and(|s| s == "all") {
        return String::new();
    }
    let mut scripts = vec![
        NATIVE_TOSTRING_EVASION,
        NAVIGATOR_PROPS_EVASION,
        WORKER_PLATFORM_EVASION,
    ];
    if stealth.fingerprint_spoofing {
        scripts.push(WEBGL_EVASION);
    }
    if stealth.fingerprint_noise {
        scripts.push(CANVAS_EVASION);
    }
    assemble(&scripts, fp)
}

/// The evasion script for an eoka Chromium build, which takes the identity
/// as launch switches: only the opt-in noise is left as script. Empty when
/// nothing is left.
pub(crate) fn build_native_evasion_script(stealth: &Stealth, fp: &Fingerprint) -> String {
    if !stealth.fingerprint_noise {
        return String::new();
    }
    assemble(
        &[NATIVE_TOSTRING_EVASION, CANVAS_EVASION, AUDIO_EVASION],
        fp,
    )
}

/// [`build_native_evasion_script`] for a dedicated worker.
pub(crate) fn build_native_worker_evasion_script(stealth: &Stealth, fp: &Fingerprint) -> String {
    if !stealth.fingerprint_noise {
        return String::new();
    }
    assemble(&[NATIVE_TOSTRING_EVASION, CANVAS_EVASION], fp)
}

/// Join `scripts` into one IIFE and fill every placeholder from `fp`. The
/// `sourceURL` names the script so the prelude can tell its own stack frames
/// from the page's (all other evaluated scripts are `<anonymous>`); it is
/// derived from the identity's seed and never reaches a page's stack.
fn assemble(scripts: &[&str], fp: &Fingerprint) -> String {
    let name = u64::from(fp.noise_seed).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    fill_placeholders(
        &format!(
            "(function(){{{}}})();\n//# sourceURL={name:016x}.js\n",
            scripts.join("\n")
        ),
        fp,
    )
}

/// Escape a string for safe use in JavaScript string literals (single pass).
fn escape_js_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '"' => out.push_str("\\\""),
            '`' => out.push_str("\\`"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\x00"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            '$' if chars.peek() == Some(&'{') => {
                out.push_str("\\${");
                chars.next();
            }
            _ => out.push(ch),
        }
    }
    out
}

fn fill_placeholders(script: &str, fp: &Fingerprint) -> String {
    let language = fp.languages.first().map_or("", String::as_str);

    // Single fill-point: every placeholder value comes from the fingerprint
    // (or config). No placeholder may survive this fold — guarded by
    // `test_placeholders_are_filled`.
    let placeholders: Vec<(&str, String)> = vec![
        ("__EOKA_PLATFORM__", escape_js_string(fp.nav_platform())),
        ("__EOKA_LANGUAGES__", json(&fp.languages, "[]")),
        ("__EOKA_LANGUAGE__", escape_js_string(language)),
        ("__EOKA_WEBGL_VENDOR__", escape_js_string(&fp.webgl_vendor)),
        (
            "__EOKA_WEBGL_RENDERER__",
            escape_js_string(&fp.webgl_renderer),
        ),
        ("__EOKA_NOISE_SEED__", fp.noise_seed.to_string()),
        ("__EOKA_SPEECH_VOICES__", json(&fp.voices, "[]")),
        (
            "__EOKA_WORKER_PLATFORM__",
            if fp.nav_platform() == crate::stealth::fingerprint::host_nav_platform() {
                "null".to_string()
            } else {
                json(&fp.nav_platform(), "null")
            },
        ),
        (
            "__EOKA_WORK_AREA__",
            json(
                &crate::stealth::fingerprint::work_area_insets(fp.platform),
                "[0,0]",
            ),
        ),
        (
            "__EOKA_MEDIA_DEVICE_KINDS__",
            json(&fp.media_devices.kinds(), "[]"),
        ),
    ];
    placeholders
        .into_iter()
        .fold(script.to_owned(), |acc, (placeholder, value)| {
            acc.replace(placeholder, &value)
        })
}

/// `value` as a JSON (and so JavaScript) literal, or `fallback`.
fn json(value: &impl serde::Serialize, fallback: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| fallback.to_string())
}

/// Build the complete evasion script based on config.
pub fn build_evasion_script(stealth: &Stealth) -> String {
    let fp = Fingerprint::resolve(stealth.user_agent.as_deref(), stealth.timezone.fixed());
    build_evasion_script_for(stealth, &fp)
}

#[cfg(test)]
mod tests;
