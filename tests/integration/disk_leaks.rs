//! What an ephemeral launch writes stays in its runtime directory, which
//! closing removes: downloads nobody watched and Chrome's crash dumps never
//! reach the user's Downloads folder or Chrome's own config directory.

use crate::support::{HttpFixture, Response};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Directory(PathBuf);

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A page whose link serves `eoka-leak.txt` as an attachment.
async fn attachment_site() -> HttpFixture {
    HttpFixture::start(|request| async move {
        if request.target == "/file" {
            let mut response = Response::html("leak");
            response.headers = vec![
                ("Content-Type".into(), "text/plain".into()),
                (
                    "Content-Disposition".into(),
                    "attachment; filename=eoka-leak.txt".into(),
                ),
            ];
            response
        } else {
            Response::html("<a id=d href=/file>file</a>")
        }
    })
    .await
}

/// Files under `root` whose path contains `part`, polled until one appears.
async fn wait_for_file(root: &Path, part: &str) -> PathBuf {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(found) = files(root).into_iter().find(|path| {
            path.components()
                .any(|component| component.as_os_str() == part)
        }) {
            return found;
        }
        assert!(
            Instant::now() < deadline,
            "no file under {part}: {:?}",
            files(root)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn files(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory)
            .into_iter()
            .flatten()
            .flatten()
        {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                pending.push(entry.path());
            } else {
                found.push(entry.path());
            }
        }
    }
    found
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn unwatched_downloads_and_crash_dumps_stay_in_the_runtime_directory() {
    let root =
        Directory(std::env::temp_dir().join(format!("eoka-leaks-{:016x}", fastrand::u64(..))));
    std::fs::create_dir(&root.0).unwrap();
    let runtime = root.0.clone();
    let browser = crate::support::launch(move |c| c.launch.runtime_dir = Some(runtime)).await;

    let site = attachment_site().await;
    let page = browser.new_page(&site.url).await.unwrap();
    page.locator("#d").click().await.unwrap();
    // Headless Chrome on Windows saves no download nobody watches (on CI
    // neither the runtime directory nor the user's Downloads folder gets it).
    #[cfg(not(windows))]
    {
        let download = wait_for_file(&root.0, "downloads").await;
        assert_eq!(download.file_name().unwrap(), "eoka-leak.txt");
    }

    let crashed = browser.new_page("about:blank").await.unwrap();
    let _ = crashed.goto("chrome://crash").await;
    let dump = wait_for_file(&root.0, "crashes").await;

    browser.close().await.unwrap();
    assert!(!dump.exists());
    assert_eq!(
        files(&root.0),
        Vec::<PathBuf>::new(),
        "closing removes the runtime directory"
    );
}

// TEMPORARY PROBE (removed before merge): what a launch leaves in the user's
// home and temp directories on each OS.
fn snapshot() -> std::collections::BTreeMap<PathBuf, u64> {
    let home = PathBuf::from(
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .unwrap(),
    );
    let mut roots = vec![std::env::temp_dir()];
    for sub in [
        ".config",
        ".cache",
        ".local",
        ".pki",
        "Downloads",
        "Library/Application Support",
        "Library/Caches",
        "Library/Saved Application State",
        "Library/Preferences",
        "AppData",
    ] {
        roots.push(home.join(sub));
    }
    let mut out = std::collections::BTreeMap::new();
    for root in roots {
        let mut pending = vec![root];
        while let Some(directory) = pending.pop() {
            if out.len() > 400_000 {
                break;
            }
            for entry in std::fs::read_dir(&directory)
                .into_iter()
                .flatten()
                .flatten()
            {
                let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                    continue;
                };
                if meta.is_dir() {
                    pending.push(entry.path());
                }
                out.insert(entry.path(), if meta.is_dir() { 0 } else { meta.len() });
            }
        }
    }
    out
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn zz_home_probe() {
    let before = snapshot();
    let browser = crate::support::launch(|_| {}).await;
    let site = attachment_site().await;
    let page = browser.new_page(&site.url).await.unwrap();
    page.locator("#d").click().await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let home = PathBuf::from(
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .unwrap(),
    );
    eprintln!("PROBE downloads dir: {:?}", files(&home.join("Downloads")));
    let tmp = std::env::temp_dir();
    for path in files(&tmp) {
        let text = path.to_string_lossy().into_owned();
        if text.contains("eoka-")
            && (text.ends_with("Preferences")
                || text.contains("downloads")
                || text.ends_with(".txt"))
        {
            let body = std::fs::read_to_string(&path).unwrap_or_default();
            let at = body.find("\"download\"").unwrap_or(0);
            eprintln!(
                "PROBE {text}: {}",
                body.get(at..(at + 300).min(body.len())).unwrap_or("")
            );
        }
    }
    let _ = browser.new_page("https://example.com").await;
    let context = browser.new_context().await.unwrap();
    let _ = context.new_page("https://example.com").await;
    let crashed = browser.new_page("about:blank").await.unwrap();
    let _ = crashed.goto("chrome://crash").await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    browser.close().await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let after = snapshot();
    let mut report = String::new();
    let mut total = 0;
    for (path, size) in &after {
        if before.get(path).is_none_or(|old| old < size) {
            total += size;
            report.push_str(&format!("+ {size:>10} {}\n", path.display()));
        }
    }
    panic!(
        "PROBE {} {} new/grown, {total} bytes\n{report}",
        std::env::consts::OS,
        report.lines().count()
    );
}
