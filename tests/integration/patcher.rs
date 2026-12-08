//! Binary patcher against a real Chrome build.

use std::path::PathBuf;

use eoka::stealth::ChromePatcher;

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "eoka-patcher-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn chrome() -> PathBuf {
    std::env::var_os("EOKA_TEST_CHROME_PATH")
        .map_or_else(|| eoka::stealth::find_chrome().unwrap(), PathBuf::from)
}

/// Stock Chrome contains none of `ChromeDriver`'s markers: the patcher must
/// return the original executable, copy nothing, and answer the next launch
/// from its cache. Before 0.11 it copied ~300 MB per launch and overwrote an
/// unrelated `cdc_acm` instruction immediate in `.text`.
#[test]
#[ignore = "requires Chrome"]
fn stock_chrome_needs_no_patching_and_is_not_copied() {
    let chrome = std::fs::canonicalize(chrome()).unwrap();
    let before = std::fs::metadata(&chrome).unwrap();
    let cache = Directory::new();
    let root = cache.0.join("patched-chrome");

    let patcher = ChromePatcher::with_cache_dir(&chrome, &root).unwrap();
    assert!(!patcher.is_patched());
    assert_eq!(patcher.get_patched_path().unwrap(), chrome);
    // macOS keeps no record of a clean binary: its stub executable is small
    // enough to rescan, and its cache holds only signed bundle copies.
    if cfg!(target_os = "macos") {
        assert!(std::fs::read_dir(&root).unwrap().next().is_none());
        return;
    }

    let names: Vec<String> = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(names[0].ends_with(".clean"), "{names:?}");
    assert!(std::fs::metadata(root.join(&names[0])).unwrap().len() < 4096);

    let again = ChromePatcher::with_cache_dir(&chrome, &root).unwrap();
    assert!(again.is_patched(), "the second launch must hit the cache");
    assert_eq!(again.get_patched_path().unwrap(), chrome);

    let after = std::fs::metadata(&chrome).unwrap();
    assert_eq!(after.len(), before.len());
    assert_eq!(after.modified().unwrap(), before.modified().unwrap());
}

/// `patch_binary: true` launches a working browser through the persistent
/// cache (`$XDG_CACHE_HOME/eoka/patched-chrome`; point `XDG_CACHE_HOME` at a
/// scratch directory to keep the run out of the real cache).
#[tokio::test]
#[ignore = "requires Chrome"]
async fn opt_in_patching_launches_a_working_browser() {
    let config = {
        let mut c = eoka::BrowserConfig::default();
        c.launch.chrome_path = Some(chrome());
        c.stealth_mut().unwrap().patch_binary = true;
        c
    };
    let browser = eoka::Browser::launch().config(config).await.unwrap();
    let page = browser.new_blank_page().await.unwrap();
    assert_eq!(
        page.eval::<String>("'patched-launch-ok'").await.unwrap(),
        "patched-launch-ok"
    );
    browser.close().await.unwrap();
}

/// A build that does embed a `ChromeDriver` marker gets a patched copy from the
/// cache, and that copy (with symlinked companions) runs. Built hermetically
/// by planting `$cdc_` over a log string in a copy of real Chrome's .rodata.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires Chrome"]
async fn patched_copy_from_the_cache_launches() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let chrome = std::fs::canonicalize(chrome()).unwrap();
    let scratch = Directory::new();
    let install = scratch.0.join("install");
    std::fs::create_dir(&install).unwrap();
    for entry in std::fs::read_dir(chrome.parent().unwrap()).unwrap() {
        let entry = entry.unwrap();
        if entry.path() != chrome {
            symlink(entry.path(), install.join(entry.file_name())).unwrap();
        }
    }
    let mut bytes = std::fs::read(&chrome).unwrap();
    let anchor = b"--enable-automation not set";
    let at = bytes
        .windows(anchor.len())
        .position(|window| window == anchor)
        .expect("log string present in this Chrome build");
    bytes[at..at + 5].copy_from_slice(b"$cdc_");
    let source = install.join("chrome");
    std::fs::write(&source, &bytes).unwrap();
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o755)).unwrap();
    drop(bytes);

    let cache = scratch.0.join("cache");
    let patcher = ChromePatcher::with_cache_dir(&source, &cache).unwrap();
    let patched = patcher.get_patched_path().unwrap();
    assert_ne!(patched, source);
    assert!(patched.starts_with(std::fs::canonicalize(&cache).unwrap()));
    let copy = std::fs::read(&patched).unwrap();
    assert!(!copy.windows(5).any(|window| window == b"$cdc_"));
    drop(copy);
    assert!(ChromePatcher::with_cache_dir(&source, &cache)
        .unwrap()
        .is_patched());

    let config = {
        let mut c = eoka::BrowserConfig::default();
        c.launch.chrome_path = Some(patched.clone());
        c
    };
    let browser = eoka::Browser::launch().config(config).await.unwrap();
    let page = browser.new_blank_page().await.unwrap();
    let user_agent = page.eval::<String>("navigator.userAgent").await.unwrap();
    assert!(user_agent.contains("Chrome/"), "{user_agent}");
    browser.close().await.unwrap();
}
