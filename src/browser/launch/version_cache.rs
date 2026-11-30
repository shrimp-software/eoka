//! Chrome's version, probed with `chrome --version` once per executable.
//!
//! Spawning Chrome only to print its version costs tens of milliseconds on
//! every launch. The result is keyed by the executable's canonical path, size
//! and modification time, kept in memory and in
//! `$XDG_CACHE_HOME/eoka/chrome-version` (or `~/.cache/eoka/chrome-version`,
//! `%LOCALAPPDATA%\eoka\chrome-version`), so an updated Chrome is probed again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::browser::discovery::FileIdentity;
use crate::util::LockExt;

/// One line: size, mtime, then the path, which may contain spaces.
fn header(key: &FileIdentity) -> String {
    format!("{} {} {}", key.len, key.mtime_ns, key.path.display())
}

fn memory() -> &'static Mutex<HashMap<FileIdentity, String>> {
    static CACHE: OnceLock<Mutex<HashMap<FileIdentity, String>>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

fn cache_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let eoka = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("eoka"));
    #[cfg(not(windows))]
    let eoka = crate::browser::discovery::cache_dir_from(
        std::env::var_os("XDG_CACHE_HOME"),
        std::env::var_os("HOME"),
    );
    Some(eoka?.join("chrome-version"))
}

fn file_for(dir: &Path, key: &FileIdentity) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    key.path.hash(&mut hasher);
    dir.join(format!("{:016x}", hasher.finish()))
}

/// A cached `a.b.c.d` version, accepted only for exactly this key.
fn parse_entry(contents: &str, key: &FileIdentity) -> Option<String> {
    let (first, version) = contents.trim_end().split_once('\n')?;
    (first == header(key) && super::is_full_version(version)).then(|| version.to_owned())
}

fn read_disk(dir: &Path, key: &FileIdentity) -> Option<String> {
    let contents = std::fs::read_to_string(file_for(dir, key)).ok()?;
    parse_entry(&contents, key)
}

fn write_disk(dir: &Path, key: &FileIdentity, version: &str) {
    let contents = format!("{}\n{version}\n", header(key));
    let written = std::fs::create_dir_all(dir)
        .and_then(|()| crate::util::write_private(&file_for(dir, key), contents.as_bytes()));
    if let Err(error) = written {
        tracing::debug!("Could not cache the Chrome version: {error}");
    }
}

/// The executable's version from the cache, or from `probe` (then cached).
pub(super) fn lookup(executable: &Path, probe: impl FnOnce() -> Option<String>) -> Option<String> {
    lookup_in(cache_dir().as_deref(), executable, probe)
}

fn lookup_in(
    dir: Option<&Path>,
    executable: &Path,
    probe: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let Ok(key) = FileIdentity::of(executable) else {
        return probe();
    };
    if let Some(version) = memory().lock_unpoisoned().get(&key).cloned() {
        return Some(version);
    }
    if let Some(version) = dir.and_then(|dir| read_disk(dir, &key)) {
        memory().lock_unpoisoned().insert(key, version.clone());
        return Some(version);
    }
    let version = probe()?;
    if let Some(dir) = dir {
        write_disk(dir, &key, &version);
    }
    memory().lock_unpoisoned().insert(key, version.clone());
    Some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> FileIdentity {
        FileIdentity {
            path: PathBuf::from("/opt/chrome dir/chrome"),
            len: 42,
            mtime_ns: 7,
        }
    }

    #[test]
    fn entries_match_only_their_own_executable() {
        let entry = format!("{}\n156.0.8078.80\n", header(&key()));
        assert_eq!(
            parse_entry(&entry, &key()).as_deref(),
            Some("156.0.8078.80")
        );
        let mut newer = key();
        newer.mtime_ns = 8;
        assert_eq!(parse_entry(&entry, &newer), None);
        assert_eq!(
            parse_entry(&format!("{}\nnot-a-version\n", header(&key())), &key()),
            None
        );
        assert_eq!(parse_entry("", &key()), None);
    }

    #[test]
    fn probes_once_and_reads_back_from_disk() {
        let dir = std::env::temp_dir().join(format!("eoka-version-cache-{}", fastrand::u64(..)));
        let executable = dir.join("chrome");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&executable, b"binary").unwrap();
        let cache = dir.join("cache");
        let key = FileIdentity::of(&executable).unwrap();
        let mut probes = 0;
        let mut probe = || {
            probes += 1;
            Some("1.2.3.4".to_owned())
        };
        assert_eq!(
            lookup_in(Some(&cache), &executable, &mut probe).as_deref(),
            Some("1.2.3.4")
        );
        assert_eq!(
            lookup_in(Some(&cache), &executable, &mut probe).as_deref(),
            Some("1.2.3.4")
        );
        assert_eq!(probes, 1);
        // A new process has only the disk copy.
        memory().lock_unpoisoned().remove(&key);
        assert_eq!(
            lookup_in(Some(&cache), &executable, || None).as_deref(),
            Some("1.2.3.4")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
