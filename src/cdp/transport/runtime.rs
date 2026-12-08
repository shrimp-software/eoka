use crate::{Error, Result};
use std::path::{Path, PathBuf};

pub(crate) struct RuntimeDirectory {
    path: Option<PathBuf>,
}

impl RuntimeDirectory {
    pub(crate) fn create(root: Option<&Path>) -> Result<Self> {
        let root = root.map_or_else(std::env::temp_dir, Path::to_path_buf);
        if !root.is_absolute() {
            return Err(Error::invalid_argument("runtime_dir must be absolute"));
        }
        std::fs::create_dir_all(&root)?;
        let root = std::fs::canonicalize(root)?;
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
                Ok(()) => return Ok(Self { path: Some(path) }),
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

fn remove_dir_if_exists(path: &Path) -> std::io::Result<()> {
    // A process that is still exiting can add files while the tree is removed.
    let mut retries = 9;
    loop {
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::DirectoryNotEmpty && retries > 0 => {
                retries -= 1;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(error) => return Err(error),
        }
    }
}
