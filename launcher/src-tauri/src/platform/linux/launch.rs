//! The worker owns the child until its entire process group is quiescent.
//! Leave an exited leader waitable so its PID cannot be recycled during Stop.
use anyhow::{Context, Result, ensure};
use rustix::process::{
    Pid, Signal, WaitId, WaitIdOptions, getpgid, getpgrp, kill_process_group, waitid,
};
use std::{
    fs,
    process::{Child, Command, ExitStatus},
    time::{Duration, Instant},
};

pub(crate) struct RunningChild {
    pub(crate) child: Child,
    group: Pid,
    stopping: Option<Instant>,
    killed: bool,
}
impl RunningChild {
    pub(crate) fn spawn(
        cmd: Command,
        installation: &mut crate::instance::Installation,
    ) -> Result<Self> {
        let mut child = installation
            .spawn(cmd)
            .context("Starting the Linux runner")?;
        let group = Pid::from_child(&child);
        if child.id() <= 1 || group == getpgrp() || getpgid(Some(group)) != Ok(group) {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("Could not verify a private runner process group");
        }
        Ok(Self {
            child,
            group,
            stopping: None,
            killed: false,
        })
    }

    fn signal(&self, signal: Signal) -> Result<()> {
        match kill_process_group(self.group, signal) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
            Err(e) => Err(e).context("Signalling the Linux runner group"),
        }
    }

    pub(crate) fn poll(&mut self, cancel: bool) -> Result<Option<ExitStatus>> {
        if cancel && self.stopping.is_none() {
            self.signal(Signal::TERM)?;
            self.stopping = Some(Instant::now());
        }
        if let Some(start) = self.stopping {
            if !self.killed && start.elapsed() >= Duration::from_millis(900) {
                self.signal(Signal::KILL)?;
                self.killed = true;
            }
            ensure!(
                start.elapsed() < Duration::from_secs(8),
                "Runner group did not stop after SIGKILL"
            );
        }
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        if waitid(WaitId::Pid(self.group), options)?.is_none() || live_group(self.child.id(), true)?
        {
            return Ok(None);
        }
        Ok(Some(self.child.wait()?))
    }
}

pub(super) fn live_group(group_id: u32, skip_leader: bool) -> Result<bool> {
    // A signal-0 check would also include our zombie leader. Do not treat
    // zombies waiting for an external reaper as running processes.
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if skip_leader && pid == group_id {
            continue;
        }
        // A process name may include ')' or arbitrary non-UTF8 bytes.
        let stat = match fs::read(entry.path().join("stat")) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                // Restricted procfs. A group member we cannot inspect is not proof of completion.
                if pid > 1
                    && Pid::from_raw(pid as i32).is_some_and(|p| {
                        getpgid(Some(p)).is_ok_and(|g| g.as_raw_pid() as u32 == group_id)
                    })
                {
                    return Err(e.into());
                }
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        let fields = stat
            .rsplit(|b| *b == b')')
            .next()
            .context("Invalid process status")?;
        let mut fields = std::str::from_utf8(fields)?.split_whitespace();
        let state = fields.next();
        let group = fields.nth(1).and_then(|s| s.parse::<u32>().ok());
        if group == Some(group_id) && !matches!(state, Some("Z" | "X")) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[test]
fn stop_after_leader_exit_escalates_without_touching_another_group() {
    use std::{process::Stdio, thread::sleep};
    let tmp = tempfile::tempdir().unwrap();
    let mut cmd = Command::new("/bin/bash");
    cmd.current_dir(tmp.path()).args(["-c",r#"(trap '' TERM; echo ready > alive; exec /bin/sleep 30) & while ! test -f alive; do :; done"#]).stdout(Stdio::null());
    let mut installation =
        crate::instance::lock_install_pair(tmp.path(), &tmp.path().join("app")).unwrap();
    let mut running = RunningChild::spawn(cmd, &mut installation).unwrap();
    let mut other = Command::new("/bin/sleep").arg("5").spawn().unwrap();
    let start = Instant::now();
    while !tmp.path().join("alive").exists() {
        assert!(start.elapsed() < Duration::from_secs(2));
        sleep(Duration::from_millis(10));
    }
    sleep(Duration::from_millis(40));
    assert!(running.poll(false).unwrap().is_none());
    while running.poll(true).unwrap().is_none() {
        sleep(Duration::from_millis(20));
    }
    assert!(running.killed);
    assert!(other.try_wait().unwrap().is_none());
    other.kill().unwrap();
    other.wait().unwrap();
}
