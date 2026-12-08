//! The bounded `chrome --version` probe (Unix only: on Windows
//! `chrome.exe --version` starts the browser instead of printing a version).

use super::*;

pub(crate) fn chrome_version_output(
    path: &Path,
    runtime: &Path,
    cancelled: &AtomicBool,
) -> Option<Vec<u8>> {
    probe_version_output(path, runtime, cancelled, Duration::from_secs(30))
}

pub(super) fn probe_version_output(
    path: &Path,
    runtime: &Path,
    cancelled: &AtomicBool,
    timeout: Duration,
) -> Option<Vec<u8>> {
    use std::io::{ErrorKind, Read};
    if cancelled.load(Ordering::Acquire) {
        return None;
    }
    let mut command = Command::new(path);
    command
        .env("TMPDIR", runtime)
        .env("TMP", runtime)
        .env("TEMP", runtime)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let child = spawn_executable(&mut command, Some(cancelled)).ok()?;
    let mut guard = ChildCleanupGuard::new(child);
    let mut stdout = guard.child.as_mut()?.stdout.take()?;
    // A descendant may inherit stdout after the probe child exits. Never hand
    // this pipe to a detached blocking reader: cancellation must close our end.
    {
        use std::os::fd::AsRawFd;
        let fd = stdout.as_raw_fd();
        // SAFETY: stdout owns this descriptor, and no other reader uses it.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1
        {
            return None;
        }
    }
    let mut bytes = [0; 4096];
    let mut used = 0;
    let deadline = Instant::now() + timeout;
    loop {
        if cancelled.load(Ordering::Acquire) || Instant::now() >= deadline {
            return None;
        }
        match stdout.read(&mut bytes[used..]) {
            Ok(0) => return Some(bytes[..used].to_vec()),
            Ok(n) => {
                used += n;
                if used == bytes.len() {
                    return Some(bytes.to_vec());
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => wait_readable(&stdout),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

/// Wait up to 20ms for output, waking as soon as it arrives.
fn wait_readable(stdout: &std::process::ChildStdout) {
    use std::os::fd::AsRawFd;
    let mut descriptor = libc::pollfd {
        fd: stdout.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd for a descriptor stdout owns; the result only
    // decides whether to read again.
    unsafe { libc::poll(&raw mut descriptor, 1, 20) };
}
