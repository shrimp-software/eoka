#[cfg(unix)]
use super::version::probe_version_output;
use super::*;

#[cfg(unix)]
struct ProbeFixture {
    runtime: crate::cdp::transport::RuntimeDirectory,
    cancelled: std::sync::Arc<AtomicBool>,
    finished: Option<std::sync::mpsc::Receiver<()>>,
}

#[cfg(unix)]
impl ProbeFixture {
    fn new(body: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Self {
            runtime: crate::cdp::transport::RuntimeDirectory::create(None).unwrap(),
            cancelled: std::sync::Arc::new(AtomicBool::new(false)),
            finished: None,
        };
        let script = fixture.runtime.path().join("version-fixture");
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        fixture
    }

    fn start(&mut self, timeout: Duration) -> tokio::task::JoinHandle<Option<Vec<u8>>> {
        let script = self.runtime.path().join("version-fixture");
        let directory = self.runtime.path().to_owned();
        let cancelled = self.cancelled.clone();
        let (finished, receiver) = std::sync::mpsc::channel();
        self.finished = Some(receiver);
        tokio::task::spawn_blocking(move || {
            let output = probe_version_output(&script, &directory, &cancelled, timeout);
            let _ = finished.send(());
            output
        })
    }

    fn release(&self) {
        self.cancelled.store(true, Ordering::Release);
        if self.runtime.path().is_dir() {
            let _ = std::fs::write(self.runtime.path().join("release"), []);
        }
    }
}

#[cfg(unix)]
impl Drop for ProbeFixture {
    fn drop(&mut self) {
        // This guard owns the directory, so it remains available while both
        // the blocking probe and its stdout-inheriting descendant stop.
        self.release();
        let deadline = Instant::now() + Duration::from_secs(3);
        if let Some(finished) = self.finished.take() {
            let _ = finished.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        }
        let started = self.runtime.path().join("descendant-started");
        let exited = self.runtime.path().join("descendant-exited");
        poll_blocking(Some(deadline), Duration::from_millis(10), || {
            (!started.exists() || exited.exists()).then_some(())
        });
        // If startup raced this bounded cleanup, removing the directory
        // also releases every shell wait loop; no orphan waits forever.
    }
}

#[cfg(unix)]
const INHERITED_STDOUT_FIXTURE: &str = r#"#!/bin/sh
(
    trap '' PIPE
    trap 'printf exited > "$TMPDIR/descendant-exited" 2>/dev/null' EXIT
    [ -d "$TMPDIR" ] || exit
    printf started > "$TMPDIR/descendant-started"
    while [ -d "$TMPDIR" ] && [ ! -e "$TMPDIR/release" ]; do sleep 0.02; done
    [ -d "$TMPDIR" ] || exit
    printf x 2>/dev/null
    printf '%s' "$?" > "$TMPDIR/write-status"
) &
if [ -d "$TMPDIR" ] && [ ! -e "$TMPDIR/release" ]; then
    printf ready > "$TMPDIR/ready"
fi
wait
"#;

#[cfg(unix)]
async fn fixture_file(path: &Path) -> String {
    crate::cdp::poll::poll_async(None, Duration::from_millis(10), || {
        std::fs::read_to_string(path)
            .ok()
            .filter(|contents| !contents.is_empty())
    })
    .await
    .expect("polling without a deadline only ends with a value")
}

#[cfg(unix)]
async fn assert_probe_closes_inherited_stdout(cancel: bool) {
    let mut fixture = ProbeFixture::new(INHERITED_STDOUT_FIXTURE);
    let probe = fixture.start(Duration::from_secs(if cancel { 30 } else { 1 }));
    tokio::time::timeout(
        Duration::from_secs(3),
        fixture_file(&fixture.runtime.path().join("ready")),
    )
    .await
    .expect("fixture must start its stdout-inheriting descendant");
    if cancel {
        fixture.cancelled.store(true, Ordering::Release);
    }
    let result = tokio::time::timeout(Duration::from_secs(3), probe).await;
    // Release even a regressed probe before asserting its result.
    fixture.release();
    let status = tokio::time::timeout(
        Duration::from_secs(3),
        fixture_file(&fixture.runtime.path().join("write-status")),
    )
    .await
    .expect("descendant must report its pipe write and exit");
    assert!(result
        .expect("cancelled or expired probe must finish")
        .unwrap()
        .is_none());
    assert_ne!(
        status, "0",
        "probe left a reader blocked on inherited stdout"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn cancelled_version_probe_closes_stdout_inherited_by_descendant() {
    assert_probe_closes_inherited_stdout(true).await;
}

#[cfg(unix)]
#[tokio::test]
async fn expired_version_probe_closes_stdout_inherited_by_descendant() {
    assert_probe_closes_inherited_stdout(false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn version_probe_caps_continuous_output_without_waiting_for_exit() {
    let mut fixture = ProbeFixture::new(
        "#!/bin/sh\nwhile [ -d \"$TMPDIR\" ]; do printf '0123456789abcdef'; done\n",
    );
    let probe = fixture.start(Duration::from_secs(30));
    let result = tokio::time::timeout(Duration::from_secs(3), probe).await;
    fixture.release();
    assert_eq!(
        result
            .expect("output cap must finish the probe before the child exits")
            .unwrap(),
        Some(b"0123456789abcdef".repeat(256))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn spawn_waits_for_a_busy_executable_instead_of_failing() {
    use std::os::unix::fs::OpenOptionsExt;
    let runtime = crate::cdp::transport::RuntimeDirectory::create(None).unwrap();
    let script = runtime.path().join("busy-fixture");
    let mut writer = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&script)
        .unwrap();
    std::io::Write::write_all(&mut writer, b"#!/bin/sh\nexit 0\n").unwrap();
    // An open write descriptor makes exec fail with ETXTBSY, as when a
    // concurrently forked child still holds a just-written file.
    assert_eq!(
        Command::new(&script).spawn().unwrap_err().kind(),
        std::io::ErrorKind::ExecutableFileBusy
    );
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(writer);
    });
    let mut child = spawn_executable(&mut Command::new(&script), None).unwrap();
    assert!(child.wait().unwrap().success());
    release.join().unwrap();

    let cancelled = AtomicBool::new(true);
    let _writer = std::fs::OpenOptions::new()
        .write(true)
        .open(&script)
        .unwrap();
    let started = Instant::now();
    assert_eq!(
        spawn_executable(&mut Command::new(&script), Some(&cancelled))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::ExecutableFileBusy
    );
    assert!(started.elapsed() < Duration::from_millis(100));
}

#[test]
fn chrome_stderr_is_drained_after_the_devtools_url() {
    let input = b"startup\nDevTools listening on ws://127.0.0.1:9333/devtools/browser/test\nGPU log after startup\n";
    let mut reader = std::io::Cursor::new(input);
    let (sender, receiver) = std::sync::mpsc::channel();
    drain_chrome_stderr(&mut reader, sender);
    assert_eq!(
        receiver.recv().unwrap().unwrap(),
        "ws://127.0.0.1:9333/devtools/browser/test"
    );
    assert_eq!(reader.position(), input.len() as u64);
    assert!(receiver.try_recv().is_err());
    let (sender, receiver) = std::sync::mpsc::channel();
    drop(receiver);
    let mut reader = std::io::Cursor::new(input);
    drain_chrome_stderr(&mut reader, sender);
    assert_eq!(reader.position(), input.len() as u64);
}

#[test]
fn debugging_ports_preserve_explicit_configuration_and_native_launches() {
    for native in [false, true] {
        assert_eq!(
            debugging_port_argument(&["--remote-debugging-port=9333".into()], native).unwrap(),
            None
        );
        assert_eq!(
            debugging_port_argument(&["--remote-debugging-port=0".into()], native).unwrap(),
            None
        );
    }
    assert_eq!(
        debugging_port_argument(&[], false).unwrap(),
        Some("--remote-debugging-port=0".into())
    );
    let native = debugging_port_argument(&[], true).unwrap().unwrap();
    let port: u16 = native
        .strip_prefix("--remote-debugging-port=")
        .unwrap()
        .parse()
        .unwrap();
    assert_ne!(port, 0);
    assert!(
        debugging_port_argument(&["--remote-debugging-portability=1".into()], true)
            .unwrap()
            .is_some()
    );
}

/// Chrome's own questions about app links are answered; the rest reach the
/// system's `xdg-settings`, also when there is none.
#[cfg(target_os = "linux")]
#[test]
fn only_checks_of_app_link_schemes_are_answered_for_xdg_settings() {
    let runtime = crate::cdp::transport::RuntimeDirectory::create(None).unwrap();
    let path = ignore_app_links(runtime.path()).unwrap();
    let (first, rest) = path.to_str().unwrap().split_once(':').unwrap();
    assert_eq!(first, runtime.path().join("bin").to_str().unwrap());
    assert_eq!(rest, std::env::var("PATH").unwrap());

    let system = runtime.path().join("system");
    std::fs::create_dir(&system).unwrap();
    let ask = |arguments: &str| {
        let output = Command::new("/bin/sh")
            .arg(format!("{first}/xdg-settings"))
            .args(arguments.split(' '))
            .env("PATH", format!("{first}:{}", system.display()))
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8(output.stdout).unwrap(),
        )
    };
    let app = "check default-url-scheme-handler tel chrome.desktop";
    let mail = "check default-url-scheme-handler mailto chrome.desktop";
    let browser = "get default-web-browser";
    assert_eq!(ask(app), (true, "yes\n".into()));
    assert_eq!(ask(mail), (false, String::new()));

    // Written by a shell: a file this process had open for writing is busy
    // while another test forks.
    let write = "printf '#!/bin/sh\necho \"$*\"\n' > \"$0\" && chmod 700 \"$0\"";
    let written = Command::new("/bin/sh")
        .args(["-c", write])
        .arg(system.join("xdg-settings"))
        .status();
    assert!(written.unwrap().success());
    assert_eq!(ask(app), (true, "yes\n".into()));
    assert_eq!(ask(mail), (true, format!("{mail}\n")));
    assert_eq!(ask(browser), (true, format!("{browser}\n")));
}

#[cfg(target_os = "linux")]
#[test]
fn a_character_set_is_named_only_where_no_locale_is() {
    for (all, ctype, lang, set) in [
        (None, None, None, Some("LC_CTYPE")),
        (Some(""), Some(""), Some(""), Some("LC_CTYPE")),
        (None, None, Some("C"), Some("LC_CTYPE")),
        (None, Some("POSIX"), None, Some("LC_CTYPE")),
        (Some("C"), None, None, Some("LC_ALL")),
        (Some("POSIX"), None, Some("C"), Some("LC_ALL")),
        (None, None, Some("en_US.UTF-8"), None),
        (None, None, Some("de_DE@euro"), None),
        (None, Some("C.UTF-8"), None, None),
        (None, Some("C"), Some("de_DE.UTF-8"), None),
        (Some("C"), None, Some("de_DE.UTF-8"), None),
        (Some("ja_JP.eucJP"), None, None, None),
    ] {
        let var = |name: &str| {
            let value = match name {
                "LC_ALL" => all,
                "LC_CTYPE" => ctype,
                "LANG" => lang,
                _ => None,
            };
            value.map(Into::into)
        };
        assert_eq!(missing_charset(var), set, "{all:?} {ctype:?} {lang:?}");
    }
}
