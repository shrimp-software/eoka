use crate::{Error, Result};
use std::path::{Path, PathBuf};

/// A launch's private directory, `<root>/eoka-<16 hex>`: the ephemeral
/// profile, Chrome's temp files, crash dumps and downloads nobody watched.
/// Removed on drop; one left by an owner that was killed is swept by the next
/// launch under the same root.
pub(crate) struct RuntimeDirectory {
    path: Option<PathBuf>,
    /// Held for the directory's lifetime; the sweep skips locked directories.
    owner: Option<std::fs::File>,
}

/// Locked while the owning process runs; the OS releases it when it dies.
const OWNER_LOCK: &str = ".eoka-owner";
/// A directory without an owner lock is one still being created, or one of
/// an eoka from before the lock, whose Chrome may run on a durable profile
/// elsewhere and use this directory as its temp directory. Leave it alone
/// for a day.
const UNLOCKED_GRACE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

impl RuntimeDirectory {
    pub(crate) fn create(root: Option<&Path>) -> Result<Self> {
        let root = root.map_or_else(std::env::temp_dir, Path::to_path_buf);
        if !root.is_absolute() {
            return Err(Error::invalid_argument("runtime_dir must be absolute"));
        }
        std::fs::create_dir_all(&root)?;
        let root = std::fs::canonicalize(root)?;
        sweep_once(&root);
        for _ in 0..100 {
            let path = root.join(format!("eoka-{:016x}", fastrand::u64(..)));
            #[cfg(unix)]
            let created = {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new().mode(0o700).create(&path)
            };
            #[cfg(not(unix))]
            let created = std::fs::create_dir(&path);
            match created {
                Ok(()) => {
                    return match lock_owner(&path) {
                        Ok(owner) => Ok(Self {
                            path: Some(path),
                            owner: Some(owner),
                        }),
                        Err(error) => {
                            let _ = remove_dir_if_exists(&path);
                            Err(error.into())
                        }
                    };
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(Error::launch(
            "Cannot allocate a unique browser runtime directory",
        ))
    }

    #[expect(clippy::expect_used, reason = "path is only taken by cleanup on drop")]
    pub(crate) fn path(&self) -> &Path {
        self.path.as_deref().expect("runtime ownership is active")
    }
    pub(crate) fn cleanup(&mut self) -> std::io::Result<()> {
        if let Some(path) = &self.path {
            // Windows cannot remove a directory holding an open file.
            drop(self.owner.take());
            remove_dir_if_exists(path).map_err(|error| {
                std::io::Error::new(
                    error.kind(),
                    format!(
                        "Failed to remove owned browser runtime {}: {}",
                        path.display(),
                        error
                    ),
                )
            })?;
            self.path = None;
        }
        Ok(())
    }
}

impl Drop for RuntimeDirectory {
    fn drop(&mut self) {
        if let Err(error) = self.cleanup() {
            tracing::warn!("Failed to remove owned browser runtime: {}", error);
        }
    }
}

/// How long removal waits for processes that are still exiting. A loaded
/// Windows machine has kept a file for more than 15 s.
const REMOVAL_GRACE: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(windows) { 45 } else { 1 });

fn remove_dir_if_exists(path: &Path) -> std::io::Result<()> {
    let deadline = std::time::Instant::now() + REMOVAL_GRACE;
    loop {
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) if held_by_exiting_process(&error) => {
                if std::time::Instant::now() >= deadline {
                    return Err(error);
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(error) => return Err(error),
        }
    }
}

/// A process that is still exiting can add files while the tree is removed.
/// On Windows it also keeps its open files: `ERROR_SHARING_VIOLATION` (32), or
/// `ERROR_ACCESS_DENIED` (5) for a file already marked for deletion.
fn held_by_exiting_process(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::DirectoryNotEmpty
        || (cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32)))
}

/// Hold the owner lock of a directory this process just created.
fn lock_owner(directory: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    // On Unix the lock is taken under another name and renamed into place,
    // so a sweep never sees an owner lock this process has not taken yet.
    #[cfg(unix)]
    let path = directory.join(format!("{OWNER_LOCK}.new"));
    #[cfg(not(unix))]
    let path = directory.join(OWNER_LOCK);
    let file = options.open(&path)?;
    #[cfg(unix)]
    {
        if !try_flock(&file) {
            return Err(std::io::Error::other("runtime owner lock is already held"));
        }
        std::fs::rename(&path, directory.join(OWNER_LOCK))?;
    }
    Ok(file)
}

/// Take an exclusive advisory lock without waiting.
#[cfg(unix)]
fn try_flock(file: &std::fs::File) -> bool {
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor is open for the duration of the call.
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

/// Sweep each root at most once per process, in the background: leftovers
/// only appear when an owner is killed, and removing a large profile must
/// not delay a launch.
fn sweep_once(root: &Path) {
    static SWEPT: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
    {
        use crate::util::LockExt;
        let mut swept = SWEPT.lock_unpoisoned();
        if swept.iter().any(|done| done == root) {
            return;
        }
        swept.push(root.to_path_buf());
    }
    let root = root.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("eoka-runtime-sweep".into())
        .spawn(move || sweep(&root));
    if let Err(error) = spawned {
        tracing::debug!("Could not start the runtime directory sweep: {error}");
    }
}

/// Remove `eoka-<16 hex>` directories under `root` whose owner is gone.
pub(super) fn sweep(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !is_runtime_name(&entry.file_name()) || !is_abandoned(&path) {
            continue;
        }
        match std::fs::remove_dir_all(&path) {
            Ok(()) => tracing::debug!("Removed abandoned browser runtime {}", path.display()),
            Err(error) => tracing::debug!(
                "Could not remove abandoned browser runtime {}: {error}",
                path.display()
            ),
        }
    }
}

fn is_runtime_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix("eoka-"))
        .is_some_and(|hex| hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A real directory of this user whose owner has exited.
fn is_abandoned(path: &Path) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !metadata.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions.
        if metadata.uid() != unsafe { libc::geteuid() } {
            return false;
        }
    }
    match owner_lock_state(&path.join(OWNER_LOCK)) {
        LockState::Held => false,
        LockState::Released => true,
        LockState::Missing => {
            let young = metadata
                .modified()
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_none_or(|age| age < UNLOCKED_GRACE);
            !young && !chrome_holds_profile(&path.join("profile"))
        }
    }
}

enum LockState {
    Held,
    Released,
    Missing,
}

fn owner_lock_state(lock: &Path) -> LockState {
    #[cfg(unix)]
    {
        match std::fs::File::open(lock) {
            Ok(file) if try_flock(&file) => LockState::Released,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => LockState::Missing,
            Ok(_) | Err(_) => LockState::Held,
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        match std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(lock)
        {
            Ok(_) => LockState::Released,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => LockState::Missing,
            Err(_) => LockState::Held,
        }
    }
}

/// Whether a Chrome still runs on `profile` (directories from eoka versions
/// before the owner lock): its `SingletonLock` on Unix, its open `lockfile`
/// on Windows.
fn chrome_holds_profile(profile: &Path) -> bool {
    #[cfg(unix)]
    {
        crate::cdp::profile::read_singleton_lock(profile).is_some_and(|owner| owner.is_live())
    }
    #[cfg(windows)]
    {
        match std::fs::remove_file(profile.join("lockfile")) {
            Ok(()) => false,
            Err(error) => error.kind() != std::io::ErrorKind::NotFound,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn cleanup_waits_for_a_file_another_process_is_closing() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = root();
        let mut runtime = RuntimeDirectory::create(Some(&root)).unwrap();
        let held = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .share_mode(0)
            .open(runtime.path().join("held"))
            .unwrap();
        let closing = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(held);
        });
        runtime.cleanup().unwrap();
        closing.join().unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn root() -> PathBuf {
        // Tests run in processes started together, where a seed taken from a
        // coarse clock can repeat; the process id cannot.
        let root = std::env::temp_dir().join(format!(
            "eoka-sweep-test-{}-{:016x}",
            std::process::id(),
            fastrand::u64(..)
        ));
        std::fs::create_dir(&root).unwrap();
        root
    }

    fn abandoned(root: &Path, name: &str, with_lock: bool) -> PathBuf {
        let path = root.join(name);
        std::fs::create_dir_all(path.join("profile")).unwrap();
        if with_lock {
            std::fs::write(path.join(OWNER_LOCK), b"").unwrap();
        }
        path
    }

    #[cfg(unix)]
    fn age(path: &Path) {
        let old = std::time::SystemTime::now() - UNLOCKED_GRACE * 2;
        std::fs::File::open(path)
            .unwrap()
            .set_modified(old)
            .unwrap();
    }

    #[test]
    fn sweep_removes_only_directories_whose_owner_is_gone() {
        let root = root();
        // Built by hand: `create` would also start a background sweep.
        let live = abandoned(&root, "eoka-0000000000000099", false);
        let owner = lock_owner(&live).unwrap();
        let dead = abandoned(&root, "eoka-00000000000000aa", true);
        let fresh_unlocked = abandoned(&root, "eoka-00000000000000bb", false);
        let other = abandoned(&root, "eoka-not-a-runtime", true);
        sweep(&root);
        assert!(live.exists(), "a live owner's directory is kept");
        assert!(
            !dead.exists(),
            "a released owner lock means the owner exited"
        );
        assert!(
            fresh_unlocked.exists(),
            "a directory still being created is kept"
        );
        assert!(other.exists(), "only eoka-<16 hex> names are touched");
        drop(owner);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Directories of eoka versions before the owner lock: removed once no
    /// Chrome runs on their profile.
    #[cfg(unix)]
    #[test]
    fn sweep_removes_old_unlocked_directories_without_a_running_chrome() {
        let root = root();
        let unused = abandoned(&root, "eoka-00000000000000cc", false);
        age(&unused);
        let mut chrome = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let in_use = abandoned(&root, "eoka-00000000000000dd", false);
        let host = crate::cdp::profile::local_hostname().unwrap();
        std::os::unix::fs::symlink(
            format!("{host}-{}", chrome.id()),
            in_use.join("profile/SingletonLock"),
        )
        .unwrap();
        age(&in_use);
        sweep(&root);
        assert!(!unused.exists());
        assert!(in_use.exists(), "a running Chrome's profile is kept");
        chrome.kill().unwrap();
        chrome.wait().unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A sweep running while other launches create their directories never
    /// takes one of them.
    #[test]
    fn sweep_never_takes_a_directory_being_created() {
        let root = root();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    sweep(&root);
                }
            });
            let runtimes: Vec<_> = (0..200)
                .map(|_| RuntimeDirectory::create(Some(&root)).unwrap())
                .collect();
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            for runtime in &runtimes {
                assert!(runtime.path().join(OWNER_LOCK).exists());
            }
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn dropping_the_runtime_removes_it_and_its_lock() {
        let root = root();
        let runtime = RuntimeDirectory::create(Some(&root)).unwrap();
        let path = runtime.path().to_path_buf();
        assert!(path.join(OWNER_LOCK).exists());
        drop(runtime);
        assert!(!path.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
