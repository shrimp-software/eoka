//! Chrome child ownership, launch and `DevTools` endpoint discovery.

#[cfg(unix)]
mod version;

#[cfg(unix)]
pub(crate) use version::chrome_version_output;

use crate::cdp::poll::poll_blocking;
use crate::{Error, Result};
use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

/// Terminate and reap a managed Chrome child without treating an already
/// exited process as an error.
pub(crate) fn stop_child(child: &mut Child) -> std::io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }

    if let Err(kill_error) = child.kill() {
        if child.try_wait()?.is_none() {
            return Err(kill_error);
        }
        return Ok(());
    }

    child.wait()?;
    Ok(())
}

/// How long an owner that drops Chrome without `Browser.close` waits for it
/// to close itself before killing it.
#[cfg(unix)]
const GRACEFUL_EXIT: Duration = Duration::from_secs(5);

/// Close an owned Chrome as `Browser.close` would, then reap it.
///
/// On Unix, closing the owner tether (Chrome's `DevTools` pipe) makes Chrome
/// shut down cleanly, flushing cookies and the rest of the profile. Chrome
/// that has not exited within [`GRACEFUL_EXIT`], and Chrome on Windows, is
/// killed.
pub(crate) fn close_child(child: &mut Child) -> std::io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    #[cfg(unix)]
    if let Some(tether) = child.stdin.take() {
        drop(tether);
        let exited = poll_blocking(
            Some(Instant::now() + GRACEFUL_EXIT),
            Duration::from_millis(5),
            || child.try_wait().transpose(),
        );
        if exited.transpose()?.is_some() {
            return Ok(());
        }
        tracing::warn!("Chrome did not close within {GRACEFUL_EXIT:?}; terminating it");
    }
    stop_child(child)
}

/// How long to retry an exec that fails with `ETXTBSY`.
const EXECUTABLE_BUSY_RETRY: Duration = Duration::from_secs(2);

/// Spawn `command`, retrying briefly while its executable is busy.
///
/// Linux refuses to exec a file that any process holds open for writing. A
/// file this process just wrote (the patched Chrome copy, or a script) can
/// still be open in a child that another thread forked before the write
/// descriptor was closed; that copy closes at the child's own exec. Retry
/// until then instead of reporting a launch failure.
fn spawn_executable(
    command: &mut Command,
    cancelled: Option<&AtomicBool>,
) -> std::io::Result<Child> {
    let deadline = Instant::now() + EXECUTABLE_BUSY_RETRY;
    let mut delay = Duration::from_millis(5);
    loop {
        match command.spawn() {
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && Instant::now() < deadline
                    && !cancelled.is_some_and(|cancelled| cancelled.load(Ordering::Acquire)) =>
            {
                std::thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

/// Own a Chrome child until it is handed to `Transport`. If the async
/// WebSocket connection future is cancelled, dropping this guard still kills
/// and reaps the process.
pub(super) struct ChildCleanupGuard {
    child: Option<Child>,
}

impl ChildCleanupGuard {
    pub(super) fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    pub(super) fn take(&mut self) -> Result<Child> {
        self.child
            .take()
            .ok_or_else(|| Error::transport("Chrome child ownership was already transferred"))
    }
}

impl Drop for ChildCleanupGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if let Err(error) = stop_child(&mut child) {
                tracing::warn!("Failed to clean up an unclaimed Chrome child: {}", error);
            }
        }
    }
}

/// Whether `args` ask for a `DevTools` port themselves.
pub(crate) fn names_debugging_port(args: &[String]) -> bool {
    last_debugging_port_switch(args).is_some()
}

/// The last `--remote-debugging-port` switch in `args`, which Chrome honours.
fn last_debugging_port_switch(args: &[String]) -> Option<&str> {
    args.iter()
        .rev()
        .find(|arg| {
            arg.as_str() == "--remote-debugging-port" || arg.starts_with("--remote-debugging-port=")
        })
        .map(String::as_str)
}

fn debugging_port_argument(args: &[String], live_session: bool) -> Result<Option<String>> {
    if last_debugging_port_switch(args).is_some() {
        return Ok(None);
    }
    let port = if live_session {
        std::net::TcpListener::bind("127.0.0.1:0")?
            .local_addr()?
            .port()
    } else {
        0
    };
    Ok(Some(format!("--remote-debugging-port={port}")))
}

/// How eoka talks to a Chrome it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DevToolsChannel {
    /// A `--remote-debugging-port`, which any local process can reach. With
    /// `live_session` the port is fixed before launch, so the profile's
    /// `DevToolsActivePort` names a port that stays usable.
    Port { live_session: bool },
    /// Chrome's `DevTools` pipe: no port, only this process can drive it.
    #[cfg(unix)]
    Pipe,
}

/// Where a started Chrome answers `DevTools`.
pub(crate) enum DevTools {
    WebSocket(String),
    #[cfg(unix)]
    Pipe(super::pipe::ChromePipe),
}

/// The `xdg-settings` a headless Chrome finds first on its `PATH`.
#[cfg(target_os = "linux")]
const XDG_SETTINGS: &str = r#"#!/bin/sh
case "$1 $2 $3" in
"check default-url-scheme-handler mailto") ;;
"check default-url-scheme-handler "*) echo yes; exit ;;
esac
PATH=${PATH#*:}
exec xdg-settings "$@"
"#;

/// The `PATH` with which Chrome does nothing on a link to another app (`tel:`,
/// `zoommtg:`), written into `runtime`.
///
/// Chrome asks "Open the app?" in a dialog no CDP command can see or answer,
/// and until it is answered the tab loses every click and key. Before it asks,
/// it runs `xdg-settings` to learn whether it handles the scheme itself, and if
/// so ignores the link. No launch switch, preference or CDP command was found
/// that does (Chrome 159). A page sees the same events as for a link that opens
/// its app without a question.
/// `mailto:` never asks, so it and every other question go to the system's own
/// `xdg-settings`.
#[cfg(target_os = "linux")]
fn ignore_app_links(runtime: &Path) -> Result<std::ffi::OsString> {
    use std::os::unix::fs::PermissionsExt;
    let directory = runtime.join("bin");
    std::fs::create_dir(&directory)?;
    let script = directory.join("xdg-settings");
    std::fs::write(&script, XDG_SETTINGS)?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))?;
    let mut path = directory.into_os_string();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into()));
    Ok(path)
}

/// The locale variable to set to `C.UTF-8` for Chrome, or `None` where one
/// names a locale already.
///
/// Chrome converts file names by the character set of its locale. Without one, as
/// in a bare container, it cannot open a file whose name is not ASCII, and an
/// upload attaches nothing. `C.UTF-8` changes the character set alone: no
/// language, no formats. Where it does not exist, Chrome runs as without it.
#[cfg(target_os = "linux")]
fn missing_charset(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<&'static str> {
    let unset = |name| var(name).is_none_or(|value| value.is_empty());
    let plain = |name| var(name).is_some_and(|value| value == "C" || value == "POSIX");
    let none_named = ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .all(|name| unset(name) || plain(name));
    // `LC_ALL` outranks the others.
    let name = if unset("LC_ALL") {
        "LC_CTYPE"
    } else {
        "LC_ALL"
    };
    none_named.then_some(name)
}

pub(crate) fn launch_chrome_with_profile_dir(
    path: &Path,
    args: &[String],
    profile_dir: &Path,
    channel: DevToolsChannel,
    runtime: &Path,
    cancelled: &AtomicBool,
) -> Result<(Child, DevTools)> {
    let mut cmd = Command::new(path);
    cmd.args(args)
        .env("TMPDIR", runtime)
        .env("TMP", runtime)
        .env("TEMP", runtime);
    #[cfg(target_os = "linux")]
    if let Some(name) = missing_charset(|name| std::env::var_os(name)) {
        cmd.env(name, "C.UTF-8");
    }
    // On Linux Chrome keeps crash dumps outside the profile, in
    // `~/.config/<product>/Crash Reports`, for good; here they go with the
    // runtime directory. (macOS and Windows keep them in the profile; their
    // crash handler outlives the browser and would recreate a directory
    // here after cleanup.) A location the caller set is kept.
    #[cfg(target_os = "linux")]
    if std::env::var_os("BREAKPAD_DUMP_LOCATION").is_none() {
        cmd.env("BREAKPAD_DUMP_LOCATION", runtime.join("crashes"));
    }
    #[cfg(target_os = "linux")]
    if args.iter().any(|arg| arg.starts_with("--headless")) {
        cmd.env("PATH", ignore_app_links(runtime)?);
    }
    let debugging_argument = match channel {
        DevToolsChannel::Port { live_session } => debugging_port_argument(args, live_session)?,
        #[cfg(unix)]
        DevToolsChannel::Pipe => None,
    };
    if let Some(argument) = &debugging_argument {
        cmd.arg(argument);
    }
    let effective_port = debugging_argument
        .as_deref()
        .or_else(|| last_debugging_port_switch(args));
    let fallback_profile_dir =
        (effective_port == Some("--remote-debugging-port=0")).then_some(profile_dir);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped()); // We need stderr to get the DevTools URL
    #[cfg(unix)]
    tether_to_owner(&mut cmd, channel == DevToolsChannel::Pipe);

    if cancelled.load(Ordering::Acquire) {
        return Err(Error::launch("Browser launch was cancelled"));
    }
    if let Some(profile) = fallback_profile_dir {
        // Chrome leaves this file behind on exit. Discovery must only consume
        // the endpoint written by the process we are about to spawn.
        if let Err(error) = std::fs::remove_file(profile.join("DevToolsActivePort")) {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(Error::launch(format!(
                    "Failed to remove stale DevToolsActivePort before launch: {error}"
                )));
            }
        }
    }
    let mut guard = ChildCleanupGuard::new(
        spawn_executable(&mut cmd, Some(cancelled))
            .map_err(|e| Error::launch(format!("Failed to launch Chrome: {e}")))?,
    );
    #[cfg(windows)]
    if let Some(child) = guard.child.as_ref() {
        windows_tether::tether(child);
    }
    #[expect(
        clippy::expect_used,
        reason = "the guard was created with a child above"
    )]
    let child = guard
        .child
        .as_mut()
        .expect("new child guard owns its process");
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error::launch("No stderr from Chrome"))?;

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || drain_chrome_stderr(BufReader::new(stderr), tx));

    let devtools = match channel {
        DevToolsChannel::Port { .. } => {
            wait_for_chrome_devtools_url(child, &rx, fallback_profile_dir, cancelled)
                .map(DevTools::WebSocket)
        }
        #[cfg(unix)]
        DevToolsChannel::Pipe => super::pipe::handshake(child, &rx, cancelled).map(DevTools::Pipe),
    };
    let devtools = match devtools {
        Ok(devtools) => devtools,
        Err(error) => {
            return match stop_child(child) {
                Ok(()) => {
                    guard.child = None;
                    Err(error)
                }
                Err(cleanup) => Err(Error::launch(format!(
                    "{error}; Chrome cleanup failed: {cleanup}"
                ))),
            };
        }
    };

    match &devtools {
        DevTools::WebSocket(url) => tracing::info!("Chrome DevTools URL: {}", url),
        #[cfg(unix)]
        DevTools::Pipe(_) => tracing::info!("Chrome DevTools pipe connected"),
    }

    Ok((guard.take()?, devtools))
}

/// Chrome's `DevTools` pipe switch: Chrome reads protocol messages from fd 3
/// and writes replies to fd 4, and shuts down cleanly once fd 3 reaches end
/// of file.
#[cfg(unix)]
const OWNER_TETHER_SWITCH: &str = "--remote-debugging-pipe";

/// Make Chrome exit when this process does, however it ends.
///
/// Chrome's stdin becomes a pipe whose write end only the returned `Child`
/// holds (`ChildStdin`, close-on-exec), and the child duplicates its read end
/// onto fd 3. When this process exits, is killed or drops the write end, the
/// kernel closes it, Chrome reads end of file on its `DevTools` pipe and
/// closes the browser as `Browser.close` would, flushing the profile and
/// releasing its lock. Without it a `SIGKILL`ed or crashed owner leaves
/// Chrome running, holding its profile.
///
/// With `carries_devtools` the pipe is also eoka's only `DevTools` channel:
/// Chrome's stdout becomes fd 4, its replies, and stdout itself goes to
/// `/dev/null`. Otherwise nothing is written to fd 3 and fd 4 is
/// `/dev/null`, and eoka uses a debugging port.
#[cfg(unix)]
fn tether_to_owner(cmd: &mut Command, carries_devtools: bool) {
    use std::os::unix::process::CommandExt;

    cmd.stdin(Stdio::piped()).arg(OWNER_TETHER_SWITCH);
    if carries_devtools {
        cmd.stdout(Stdio::piped());
    }
    // SAFETY: the closure runs between fork and exec, after the standard
    // streams are in place, and only makes async-signal-safe calls (`dup2`,
    // `open`, `close`); it allocates nothing and takes no locks.
    unsafe {
        cmd.pre_exec(move || {
            const PIPE_READ: libc::c_int = 3;
            const PIPE_WRITE: libc::c_int = 4;
            if libc::dup2(libc::STDIN_FILENO, PIPE_READ) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if carries_devtools && libc::dup2(libc::STDOUT_FILENO, PIPE_WRITE) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let null = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY);
            if null < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let null_target = if carries_devtools {
                libc::STDOUT_FILENO
            } else {
                PIPE_WRITE
            };
            if null != null_target {
                if libc::dup2(null, null_target) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                libc::close(null);
            }
            Ok(())
        });
    }
}

/// Make Chrome exit when this process does, however it ends (Windows).
///
/// Chrome reads its `DevTools` pipe from C runtime descriptors 3 and 4, which
/// `std::process::Command` cannot hand to a child, so Windows uses a job
/// object instead: every spawned Chrome joins one job created with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, whose only handle this process holds
/// and never closes. When the process exits or is killed, Windows closes
/// that handle and terminates every Chrome still in the job. Unlike the Unix
/// pipe this is not a clean `Browser.close`, but Windows releases the profile
/// lock with the process. Helpers Chrome starts before it joins the job exit
/// with the browser process.
#[cfg(windows)]
mod windows_tether {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    /// The job's handle, as an integer so the static is `Sync`.
    static JOB: OnceLock<Option<usize>> = OnceLock::new();

    fn create_job() -> Option<usize> {
        // SAFETY: null attributes and name create an unnamed job with a
        // non-inheritable handle; the info struct is plain data, zeroed
        // except for the limit flags, and its size is passed alongside it.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                tracing::warn!(
                    "Chrome will outlive a killed owner: CreateJobObjectW failed: {}",
                    std::io::Error::last_os_error()
                );
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            // Breakaway stays possible for a Chrome helper that asks for it
            // (otherwise its launch would fail); others stay in the job.
            info.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            let size = u32::try_from(std::mem::size_of_val(&info)).unwrap_or(u32::MAX);
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast(),
                size,
            ) == 0
            {
                tracing::warn!(
                    "Chrome will outlive a killed owner: SetInformationJobObject failed: {}",
                    std::io::Error::last_os_error()
                );
                return None;
            }
            Some(job as usize)
        }
    }

    pub(super) fn tether(child: &Child) {
        let Some(job) = *JOB.get_or_init(create_job) else {
            return;
        };
        // SAFETY: both handles are live: the job's is never closed and the
        // child's is owned by `child` for the duration of the call.
        let assigned =
            unsafe { AssignProcessToJobObject(job as HANDLE, child.as_raw_handle() as HANDLE) };
        if assigned == 0 {
            tracing::warn!(
                "Chrome will outlive a killed owner: AssignProcessToJobObject failed: {}",
                std::io::Error::last_os_error()
            );
        }
    }
}

fn drain_chrome_stderr(
    reader: impl BufRead,
    sender: std::sync::mpsc::Sender<std::result::Result<String, String>>,
) {
    let mut sender = Some(sender);
    let mut stderr_tail = std::collections::VecDeque::new();
    for line in reader.lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                if let Some(sender) = sender.take() {
                    let _ = sender.send(Err(format!("failed to read Chrome stderr: {error}")));
                } else {
                    tracing::warn!("Chrome stderr reader failed after startup: {error}");
                }
                return;
            }
        };
        tracing::trace!("Chrome stderr: {}", line);
        if sender.is_none() {
            continue;
        }
        if let Some((_, endpoint)) = line.split_once("DevTools listening on ws://") {
            if let Some(sender) = sender.take() {
                let _ = sender.send(Ok(format!("ws://{}", endpoint.trim())));
            }
            stderr_tail.clear();
        } else {
            stderr_tail.push_back(line);
            if stderr_tail.len() > 20 {
                stderr_tail.pop_front();
            }
        }
    }
    if let Some(sender) = sender {
        let message = if stderr_tail.is_empty() {
            "Chrome exited during startup and produced no stderr".to_string()
        } else {
            let stderr = Vec::from(stderr_tail).join("\n");
            let advice = if stderr.contains("Running as root without --no-sandbox") {
                "\nChrome will not run its sandbox as root. Run as a non-root user, \
                 or turn the sandbox off: set EOKA_NO_SANDBOX=1, or \
                 `config.launch.sandbox = false` on the BrowserConfig passed to launch."
            } else {
                ""
            };
            format!("Chrome exited during startup. stderr:\n{stderr}{advice}")
        };
        let _ = sender.send(Err(message));
    }
}

/// How often the wait also checks cancellation, `DevToolsActivePort` and exit.
const DEVTOOLS_CHECK_INTERVAL: Duration = Duration::from_millis(50);

/// The launch error for a Chrome that stopped while eoka waited for `what`.
pub(super) fn startup_exit(child: &mut Child, what: &str, stderr: &str) -> Error {
    let status = child
        .try_wait()
        .ok()
        .flatten()
        .map_or_else(|| "still running".to_string(), |status| status.to_string());
    Error::launch(format!(
        "Failed waiting for {what}: process {status}; {stderr}"
    ))
}

fn wait_for_chrome_devtools_url(
    child: &mut Child,
    rx: &std::sync::mpsc::Receiver<std::result::Result<String, String>>,
    profile_dir: Option<&Path>,
    cancelled: &AtomicBool,
) -> Result<String> {
    let deadline = Instant::now() + Duration::from_secs(30);

    // Blocks on the stderr channel between checks, so the URL is picked up
    // the moment Chrome prints it.
    poll_blocking(Some(deadline), Duration::ZERO, || {
        if cancelled.load(Ordering::Acquire) {
            return Some(Err(Error::launch("Browser launch was cancelled")));
        }
        match rx.recv_timeout(DEVTOOLS_CHECK_INTERVAL) {
            Ok(Ok(url)) => return Some(Ok(url)),
            Ok(Err(stderr)) => {
                return Some(Err(startup_exit(child, "Chrome DevTools URL", &stderr)));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Some(Err(Error::launch(
                    "Failed waiting for Chrome DevTools URL: stderr reader exited unexpectedly",
                )));
            }
        }

        if let Some(dir) = profile_dir {
            if let Some(port) = crate::cdp::profile::read_devtools_active_port(dir) {
                return Some(
                    crate::cdp::discover::discover_browser_ws("127.0.0.1", port).map_err(|error| {
                        Error::launch(format!(
                            "Chrome wrote DevToolsActivePort ({port}) but discovery failed: {error}"
                        ))
                    }),
                );
            }
        }

        if matches!(child.try_wait(), Ok(Some(_))) {
            let stderr = rx
                .recv_timeout(Duration::from_millis(250))
                .ok()
                .and_then(std::result::Result::err)
                .unwrap_or_else(|| "Chrome exited before printing DevTools URL".to_string());
            return Some(Err(startup_exit(child, "Chrome DevTools URL", &stderr)));
        }

        None
    })
    .unwrap_or_else(|| {
        Err(Error::launch(
            "Failed waiting for Chrome DevTools URL after 30s",
        ))
    })
}

#[cfg(test)]
mod tests;
