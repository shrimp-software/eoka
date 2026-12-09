#![expect(clippy::unwrap_used, reason = "test helpers")]

use super::*;
use crate::{LaunchOptions, Profile};
use std::os::unix::fs::symlink;

fn temp_profile_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "eoka-browser-test-{}-{}-{}",
        std::process::id(),
        name,
        fastrand::u64(..)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A live process on this host that is not this one, standing in for the
/// Chrome that holds a profile. Its argv (`sleep 60`) never contains
/// "--headless", so the liveness and headless-detection branches run without
/// a real Chrome. Killed and reaped on drop.
struct FakeOwner(std::process::Child);

impl Drop for FakeOwner {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn lock_live(dir: &std::path::Path) -> FakeOwner {
    let owner = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    // Until execve finishes, the child's argv is empty or still ours.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while crate::cdp::profile::read_process_argv(owner.id()).is_none_or(|argv| {
        argv.first()
            .is_none_or(|program| !program.ends_with("sleep"))
    }) {
        assert!(std::time::Instant::now() < deadline, "sleep never started");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let host = crate::cdp::profile::local_hostname().unwrap();
    symlink(format!("{host}-{}", owner.id()), dir.join("SingletonLock")).unwrap();
    FakeOwner(owner)
}

#[test]
fn sandbox_switches_match_every_chromium_prefix_and_case() {
    for arg in [
        "--no-sandbox",
        "-no-sandbox",
        "/no-sandbox",
        "--No-Sandbox",
        "--disable-gpu-sandbox=1",
        "--single-process",
        "--no-zygote",
        "--in-process-gpu",
    ] {
        assert!(disables_sandbox(arg), "{arg}");
    }
    for arg in [
        "--headless=new",
        "--sandbox-ipc",
        "chrome",
        "--no-sandboxing",
    ] {
        assert!(!disables_sandbox(arg), "{arg}");
    }
}

#[test]
fn no_lock_returns_none() {
    let dir = temp_profile_dir("no-lock");
    assert!(try_attach_existing(&dir, true, false, true)
        .unwrap()
        .is_none());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn stale_lock_is_cleared_and_returns_none() {
    let dir = temp_profile_dir("stale-lock");
    // A pid this large is never a real live process.
    symlink("some-host-2147483647", dir.join("SingletonLock")).unwrap();

    assert!(try_attach_existing(&dir, true, false, true)
        .unwrap()
        .is_none());
    assert!(
        !dir.join("SingletonLock").exists(),
        "stale lock should have been removed"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn headless_mismatch_errors_before_touching_the_network() {
    let dir = temp_profile_dir("headless-mismatch");
    let _owner = lock_live(&dir);
    // No DevToolsActivePort written — if the headless check didn't run
    // first, this would produce the "no debug port" error instead.
    let error = try_attach_existing(&dir, true, false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("non-headless") && error.contains("requesting headless mode"),
        "expected a headless/headed mismatch error, got: {error}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn reuse_not_allowed_errors_before_other_checks() {
    let dir = temp_profile_dir("no-reuse");
    let _owner = lock_live(&dir);
    // Headless mismatch, sandbox unverifiable and no debug port: the policy
    // error must still be the one reported.
    let error = try_attach_existing(&dir, true, true, false)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("explicit executable or runtime policy requires a new process"),
        "expected the reuse-policy error, got: {error}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn stale_lock_is_cleared_even_when_reuse_is_not_allowed() {
    let dir = temp_profile_dir("stale-lock-no-reuse");
    symlink("some-host-2147483647", dir.join("SingletonLock")).unwrap();

    assert!(try_attach_existing(&dir, true, false, false)
        .unwrap()
        .is_none());
    assert!(!dir.join("SingletonLock").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn live_lock_without_debug_port_errors() {
    let dir = temp_profile_dir("no-port");
    let _owner = lock_live(&dir);

    // Matches our own (non-headless) argv, so the headless check passes
    // and the missing-port error is what should surface.
    let error = try_attach_existing(&dir, false, false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("debug port"),
        "expected a missing-debug-port error, got: {error}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn unresponsive_port_errors() {
    let dir = temp_profile_dir("bad-port");
    let _owner = lock_live(&dir);
    // Port 0 is never a connectable listener.
    std::fs::write(dir.join("DevToolsActivePort"), "0\n/devtools/browser/x\n").unwrap();

    let error = try_attach_existing(&dir, false, false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("isn't responding"),
        "expected an unresponsive-port error, got: {error}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

// Privacy regression: profile dirs hold the cookie store and previously
// landed in /tmp with default umask (world-readable). They must be 0700.
#[cfg(unix)]
#[test]
fn profile_dirs_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = RuntimeDirectory::create(None).unwrap();
    let owned = BrowserProfile::create(&BrowserConfig::default(), &runtime).unwrap();
    let mode = std::fs::metadata(&owned.path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700, "spawned temp profile dir must be 0700");
    std::fs::remove_dir_all(&owned.path).unwrap();

    let custom = temp_profile_dir("user-supplied");
    std::fs::set_permissions(&custom, std::fs::Permissions::from_mode(0o750)).unwrap();
    let guard = BrowserProfile::create(
        &BrowserConfig {
            launch: LaunchOptions {
                profile: Profile::durable(&custom),
                ..LaunchOptions::default()
            },
            ..BrowserConfig::default()
        },
        &runtime,
    )
    .unwrap();
    let mode = std::fs::metadata(&guard.path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o750,
        "user-supplied profile permissions must be preserved"
    );
    std::fs::remove_dir_all(&custom).unwrap();
}

#[test]
fn a_windows_install_names_its_version_by_directory() {
    let install = temp_profile_dir("version-directory");
    let chrome = install.join("chrome.exe");
    std::fs::write(&chrome, b"").unwrap();
    assert_eq!(installed_version_directory(&chrome), None);
    for name in ["156.0.8078.9", "156.0.8078.80", "Locales", "157.0.1"] {
        std::fs::create_dir(install.join(name)).unwrap();
    }
    std::fs::write(install.join("158.0.0.0"), b"").unwrap();
    assert_eq!(
        installed_version_directory(&chrome).as_deref(),
        Some("156.0.8078.80")
    );
    std::fs::remove_dir_all(install).unwrap();
}

#[test]
fn energy_saver_writes_and_takes_back_only_its_own_setting() {
    let on = energy_saver_local_state(None, true).unwrap();
    let on: serde_json::Value = serde_json::from_slice(&on).unwrap();
    assert_eq!(on["performance_tuning"]["battery_saver_mode"]["state"], 3);

    // Other Local State keys survive both directions.
    let existing = br#"{"browser":{"enabled_labs_experiments":[]},"performance_tuning":{"battery_saver_mode":{"state":1}}}"#;
    let on = energy_saver_local_state(Some(existing), true).unwrap();
    let on: serde_json::Value = serde_json::from_slice(&on).unwrap();
    assert_eq!(on["performance_tuning"]["battery_saver_mode"]["state"], 3);
    assert!(on["browser"]["enabled_labs_experiments"].is_array());
    let off = energy_saver_local_state(Some(&serde_json::to_vec(&on).unwrap()), false).unwrap();
    let off: serde_json::Value = serde_json::from_slice(&off).unwrap();
    assert!(off["performance_tuning"]["battery_saver_mode"]
        .get("state")
        .is_none());
    assert!(off["browser"]["enabled_labs_experiments"].is_array());

    // Nothing to write: off with no file, a user's own setting, or already on.
    assert!(energy_saver_local_state(None, false).is_none());
    assert!(energy_saver_local_state(Some(existing), false).is_none());
    assert!(energy_saver_local_state(
        Some(br#"{"performance_tuning":{"battery_saver_mode":{"state":3}}}"#),
        true
    )
    .is_none());
    assert!(energy_saver_local_state(Some(b"not json"), true).is_none());
}
