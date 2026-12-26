//! What an ephemeral launch writes stays in its runtime directory, which
//! closing removes: downloads nobody watched and Chrome's crash dumps never
//! reach the user's Downloads folder or Chrome's own config directory.

use crate::support::{Directory, HttpFixture, Response};
use std::path::{Path, PathBuf};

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
/// Skips a download Chrome is still writing (`Unconfirmed <n>.crdownload`).
#[cfg(not(windows))]
async fn wait_for_file(root: &Path, part: &str) -> PathBuf {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(found) = files(root).into_iter().find(|path| {
            path.extension().is_none_or(|ext| ext != "crdownload")
                && path
                    .components()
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

    // Linux Chrome writes crash dumps outside the profile unless told where.
    #[cfg(target_os = "linux")]
    let dump = {
        let crashed = browser.new_page("about:blank").await.unwrap();
        let _ = crashed.goto("chrome://crash").await;
        wait_for_file(&root.0, "crashes").await
    };

    browser.close().await.unwrap();
    #[cfg(target_os = "linux")]
    assert!(!dump.exists());
    assert_eq!(
        files(&root.0),
        Vec::<PathBuf>::new(),
        "closing removes the runtime directory"
    );
}
