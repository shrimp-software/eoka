use eoka::Browser;

#[tokio::test]
#[ignore = "requires headed Chrome and DISPLAY; disposable profiles"]
async fn explicit_and_live_debug_ports_ignore_stale_profile_discovery() {
    for explicit in [true, false] {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let profile = std::env::temp_dir().join(format!(
            "eoka-port-fixture-{}-{}",
            std::process::id(),
            fastrand::u64(..)
        ));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&profile)
                .unwrap();
        }
        #[cfg(not(unix))]
        std::fs::create_dir(&profile).unwrap();
        std::fs::write(
            profile.join("DevToolsActivePort"),
            "9\n/devtools/browser/stale\n",
        )
        .unwrap();
        let browser = Browser::launch_with(|config| {
            config.mode = eoka::Mode::Plain;
            config.launch.headless = false;
            config.launch.profile = eoka::Profile::durable(&profile);
            config
                .launch
                .extra_args
                .extend(["--no-first-run".into(), "--no-default-browser-check".into()]);
            if explicit {
                config
                    .launch
                    .extra_args
                    .push(format!("--remote-debugging-port={port}"));
            }
        })
        .await
        .unwrap();
        let page = browser.new_page("about:blank").await.unwrap();
        assert!(!page
            .eval::<bool>("navigator.webdriver")
            .no_await()
            .await
            .unwrap());
        if explicit {
            assert!(eoka::cdp::discover_browser_ws("127.0.0.1", port).is_ok());
        }
        browser.close().await.unwrap();
        std::fs::remove_dir_all(profile).unwrap();
    }
}

/// Paths of every file named `name` under `root`.
#[cfg(unix)]
fn files_named(root: &std::path::Path, name: &str) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                directories.push(path);
            } else if entry.file_name() == name {
                found.push(path);
            }
        }
    }
    found
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires Chrome"]
async fn an_ephemeral_stealth_launch_opens_no_debugging_port() {
    use std::os::unix::fs::DirBuilderExt;
    for explicit in [false, true] {
        // Short: Chrome's SingletonSocket path under it must fit a Unix socket.
        let runtime = std::env::temp_dir().join(format!("eoka-pp-{}", fastrand::u32(..)));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&runtime)
            .unwrap();
        let browser = crate::support::launch(|config| {
            config.launch.runtime_dir = Some(runtime.clone());
            if explicit {
                config
                    .launch
                    .extra_args
                    .push("--remote-debugging-port=0".into());
            }
        })
        .await;
        let page = browser.new_page("about:blank").await.unwrap();
        assert_eq!(page.eval::<i32>("1 + 1").await.unwrap(), 2);
        let ports = files_named(&runtime, "DevToolsActivePort");
        if explicit {
            let [file] = ports.as_slice() else {
                panic!("one DevToolsActivePort expected, found {ports:?}");
            };
            let port: u16 = std::fs::read_to_string(file)
                .unwrap()
                .lines()
                .next()
                .unwrap()
                .parse()
                .unwrap();
            assert!(eoka::cdp::discover_browser_ws("127.0.0.1", port).is_ok());
        } else {
            assert!(ports.is_empty(), "Chrome opened a DevTools port: {ports:?}");
        }
        browser.close().await.unwrap();
        std::fs::remove_dir_all(runtime).unwrap();
    }
}
