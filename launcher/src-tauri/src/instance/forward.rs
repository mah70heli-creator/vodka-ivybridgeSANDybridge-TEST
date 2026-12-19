//! The single-instance plugin sends only argv and cwd. Use its synchronous
//! callback as a notification for a sender-resolved payload. Registration
//! serializes senders; a shared file lock makes the payload valid only until
//! that sender exits. Never reconstruct an executable from argv[0].
use std::{
    fs::{File, TryLockError},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

const REQUEST: &str = "forward-play.json";

#[derive(Serialize, Deserialize)]
pub(super) struct Identity {
    executable: PathBuf,
    root: PathBuf,
}

impl Identity {
    pub(super) fn current(launcher: &Path) -> Result<Self> {
        Self::resolve(&std::env::current_exe()?, launcher)
    }

    fn resolve(exe: &Path, launcher: &Path) -> Result<Self> {
        Ok(Self {
            executable: exe.canonicalize()?,
            root: launcher
                .parent()
                .context("Missing launcher folder")?
                .canonicalize()?,
        })
    }

    pub(super) fn publish(&self, dir: &Path) -> Result<super::Held> {
        let path = dir.join(REQUEST);
        crate::settings::atomic_write(&path, &serde_json::to_vec(self)?)?;
        let file = File::options().read(true).write(true).open(path)?;
        file.try_lock_shared()?;
        Ok(super::Held::new(file))
    }

    pub(super) fn accepts(&self, dir: &Path) -> bool {
        let Ok(file) = File::options()
            .read(true)
            .write(true)
            .open(dir.join(REQUEST))
        else {
            return false;
        };
        if !matches!(file.try_lock(), Err(TryLockError::WouldBlock)) {
            return false;
        }
        let Ok(sender) = serde_json::from_reader::<_, Identity>(file) else {
            return false;
        };
        sender.executable.is_absolute()
            && sender.root.is_absolute()
            && same_file::is_same_file(&self.root, sender.root).unwrap_or(false)
            && same_file::is_same_file(&self.executable, sender.executable).unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_a_live_payload_for_both_the_executable_and_install_root_can_play() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("A");
        let b = dir.path().join("B");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let exe = a.join("launcher");
        let other = b.join("launcher");
        fs::write(&exe, []).unwrap();
        fs::hard_link(&exe, &other).unwrap();
        let owner = Identity::resolve(&exe, &exe).unwrap();
        assert!(!owner.accepts(dir.path()));
        let path = dir.path().join(REQUEST);
        fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({
                "executable": owner.executable,
            }))
            .unwrap(),
        )
        .unwrap();
        let incomplete = File::open(&path).unwrap();
        incomplete.try_lock_shared().unwrap();
        assert!(!owner.accepts(dir.path()));
        drop(incomplete);
        let payload = owner.publish(dir.path()).unwrap();
        assert!(owner.accepts(dir.path()));
        drop(payload);
        assert!(!owner.accepts(dir.path()));
        let different_root = Identity::resolve(&other, &other)
            .unwrap()
            .publish(dir.path())
            .unwrap();
        assert!(!owner.accepts(dir.path()));
        drop(different_root);
        let renamed = a.join("other");
        fs::write(&renamed, []).unwrap();
        let _different_binary = Identity::resolve(&renamed, &renamed)
            .unwrap()
            .publish(dir.path())
            .unwrap();
        assert!(!owner.accepts(dir.path()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn path_lookup_runs_b_even_with_the_same_bare_command_in_working_directory_a() {
        use std::{
            io::{BufRead, BufReader, Write},
            process::{Command, Stdio},
        };
        const IPC: &str = "VODKA_TEST_FORWARD";
        if let Some(dir) = std::env::var_os(IPC) {
            assert_eq!(std::env::args().next().unwrap(), "launcher");
            let sender = Identity::current(&std::env::current_exe().unwrap()).unwrap();
            assert!(sender.root.ends_with("B"));
            let _payload = sender.publish(Path::new(&dir)).unwrap();
            println!("READY");
            std::io::stdin().read_line(&mut String::new()).unwrap();
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("A");
        let b = dir.path().join("B");
        for folder in [&a, &b] {
            fs::create_dir(folder).unwrap();
            fs::copy(std::env::current_exe().unwrap(), folder.join("launcher")).unwrap();
        }
        let owner = Identity::resolve(&a.join("launcher"), &a.join("launcher")).unwrap();
        let mut command = Command::new("launcher");
        command
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .current_dir(&a)
            .env("PATH", &b)
            .env(IPC, dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = crate::tests_contract::start_fixture(|| command.spawn());
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        while !line.contains("READY") {
            assert!(out.read_line(&mut line).unwrap() > 0);
        }
        let sender = Identity::resolve(&b.join("launcher"), &b.join("launcher")).unwrap();
        assert!(sender.accepts(dir.path()));
        assert!(!owner.accepts(dir.path()));
        child.stdin.take().unwrap().write_all(b"exit\n").unwrap();
        assert!(child.wait().unwrap().success());
    }
}
