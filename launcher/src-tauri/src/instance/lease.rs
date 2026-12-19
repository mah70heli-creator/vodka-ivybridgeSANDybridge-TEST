//! Keep the runtime and session exclusive while the host supervises a child.
//! Adapters extend the kernel locks across a launcher crash.
use anyhow::{Context, Result, bail};
use std::{
    fs::{File, OpenOptions, TryLockError},
    io,
    path::Path,
    process::{Child, ChildStdin, Command},
};

#[cfg(test)]
mod tests;

use super::Held;
use crate::platform::lease as platform;

const BUSY: &str = "This VODKA installation is already in use. Close the other game or wait for the update to finish.";
// Preserve the existing user-facing message while letting automatic operations
// defer on contention without treating permissions or I/O errors as transient.
#[derive(Debug)]
pub struct InstallBusy(pub String);

impl std::fmt::Display for InstallBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InstallBusy {}

pub(super) const LOCK: &str = ".vodka-install.lock";

// NFS emulates exclusive flock with a write lock. Even existing files must
// first be opened read-write. Local filesystems may allow read-only locks.
fn open_with(mut open: impl FnMut(bool) -> io::Result<File>) -> io::Result<File> {
    match open(true) {
        Ok(file) => Ok(file),
        Err(error) if platform::busy(&error) => Err(error),
        Err(_) => open(false),
    }
}

fn acquire(path: &Path) -> Result<Held> {
    let file = open_with(|write| {
        let mut options = OpenOptions::new();
        platform::configure(&mut options);
        options
            .read(true)
            .write(write)
            .create(write)
            .truncate(false)
            .open(path)
    });
    let file = match file {
        Err(error) if platform::busy(&error) => bail!(InstallBusy(BUSY.into())),
        other => other.with_context(|| format!(
            "Cannot open the installation lock at {}. Use a writable folder or have its owner create a readable lock file.", path.display()
        ))?,
    };
    match file.try_lock() {
        Ok(()) => Ok(Held::new(file)),
        Err(TryLockError::WouldBlock) => bail!(InstallBusy(BUSY.into())),
        Err(TryLockError::Error(error)) => Err(error).context("Cannot lock the VODKA installation. Network shares may require write access to the lock file."),
    }
}

// Never unlink a lock file. Another process may already have it open.
pub fn lock_install(root: &Path) -> Result<Held> {
    acquire(&root.join(LOCK))
}

pub(super) fn user_session(dir: &Path) -> Result<Held> {
    acquire(&dir.join("running.lock"))
}

#[derive(Debug)]
pub struct Installation {
    locks: Vec<Held>,
    // Only the Linux monitor needs a channel. Replacing it after a retry
    // lets the previous monitor exit once the preceding group has stopped.
    monitor: Option<ChildStdin>,
}

pub fn lock_install_pair(root: &Path, launcher: &Path) -> Result<Installation> {
    let folder = launcher.parent().context("Missing launcher folder")?;
    lock_roots(root, folder)
}

pub(super) fn lock_roots(root: &Path, folder: &Path) -> Result<Installation> {
    let mut files = vec![lock_install(root)?];
    if !same_file::is_same_file(root, folder)? {
        files.push(lock_install(folder)?);
    }
    Ok(Installation {
        locks: files,
        monitor: None,
    })
}

impl Installation {
    pub(super) fn for_runner(mut self, dir: &Path) -> Result<Self> {
        self.locks.push(user_session(dir)?);
        Ok(self)
    }

    pub fn spawn(&mut self, command: Command) -> io::Result<Child> {
        let (child, monitor) = platform::spawn(command, self.locks.iter().map(|held| &held.file))?;
        self.monitor = monitor;
        // If a wait fails or the worker unwinds before confirmed exit, let
        // the monitor keep the kernel locks until the group really stops.
        for held in &mut self.locks {
            held.unlock_on_drop = self.monitor.is_none();
        }
        Ok(child)
    }

    pub fn reaped(&mut self) {
        self.monitor.take();
        for held in &mut self.locks {
            held.unlock_on_drop = true;
        }
    }
}
