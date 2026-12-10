use crate::support::{self, HttpFixture, Response};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Directory(PathBuf);

impl Directory {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "eoka-downloads-{label}-{}-{}",
            std::process::id(),
            fastrand::u64(..)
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

/// Every page saves a download named after its `?name=` on load, without a
/// tool call, as a hostile page would.
async fn downloading_site() -> HttpFixture {
    HttpFixture::start(|request| async move {
        let name = request
            .target
            .split_once("?name=")
            .map_or("unnamed", |(_, name)| name)
            .to_owned();
        Response::html(&format!(
            r#"<a id="a" download="{name}.sh" href="data:text/plain,payload">x</a>
<script>document.getElementById("a").click()</script>"#
        ))
    })
    .await
}

async fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.is_file() {
        assert!(
            Instant::now() < deadline,
            "{} never appeared",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn page_started_downloads_stay_in_the_download_dir() {
    let downloads = Directory::new("rest");
    let watched = Directory::new("watch");
    let site = downloading_site().await;
    let browser = support::launch(|c| c.launch.download_dir = Some(downloads.0.clone())).await;

    browser
        .new_page(&format!("{}?name=first", site.url))
        .await
        .unwrap();
    wait_for_file(&downloads.0.join("first.sh")).await;

    browser
        .watch_downloads(&watched.0)
        .await
        .unwrap()
        .stop()
        .await
        .unwrap();
    browser
        .new_page(&format!("{}?name=after-watch", site.url))
        .await
        .unwrap();
    wait_for_file(&downloads.0.join("after-watch.sh")).await;
    assert_eq!(std::fs::read_dir(&watched.0).unwrap().count(), 0);
    browser.close().await.unwrap();
}

#[tokio::test]
async fn a_missing_download_dir_fails_the_launch() {
    let missing = std::env::temp_dir().join(format!("eoka-missing-{}", fastrand::u64(..)));
    let error = eoka::Browser::launch_with(|c| c.launch.download_dir = Some(missing))
        .await
        .err()
        .unwrap();
    assert_eq!(error.code(), eoka::ErrorCode::InvalidArgument);
}
