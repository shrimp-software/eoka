//! Fixtures shared by the unit tests.

use std::time::Duration;

/// A fresh, empty directory to use as a profile.
pub(crate) fn temp_profile_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "eoka-profile-test-{}-{}",
        std::process::id(),
        fastrand::u64(..)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Chrome for the ignored browser tests, at `EOKA_TEST_CHROME_PATH` if set.
pub(crate) async fn launch_chrome() -> crate::Browser {
    crate::Browser::launch_with(|config| {
        config.launch.chrome_path = std::env::var_os("EOKA_TEST_CHROME_PATH").map(Into::into);
        config.cdp_timeout = Duration::from_secs(5);
    })
    .await
    .unwrap()
}
