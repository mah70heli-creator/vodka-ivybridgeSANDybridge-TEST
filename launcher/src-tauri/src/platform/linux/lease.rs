//! Keep the lease in a separate process, never in umu, Wine or wineserver.
//! The group leader registers itself before exec so a launcher crash between
//! fork and spawn returning cannot leave a running group without a lease.
use rustix::{
    io::{FdFlags, fcntl_setfd, write},
    process::getpid,
};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::unix::process::CommandExt,
    process::{Child, ChildStdin, Command, Stdio},
    thread,
    time::Duration,
};

pub(crate) fn configure(_: &mut OpenOptions) {}

pub(crate) fn busy(_: &io::Error) -> bool {
    false
}

#[cfg(not(test))]
const MONITOR: &str = "--monitor-runner-lease";

#[cfg(not(test))]
pub(crate) fn monitor_requested() -> bool {
    std::env::args_os().nth(1).is_some_and(|s| s == MONITOR)
}

pub(crate) fn monitor() -> io::Result<()> {
    let mut input = io::stdin().lock();
    io::stdout().write_all(b"R")?;
    io::stdout().flush()?;
    let mut bytes = [0u8; 4];
    match input.read_exact(&mut bytes) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
        Err(e) => return Err(e),
    }
    let group = u32::from_ne_bytes(bytes);
    if group <= 1 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // While the launcher is alive it does the polling. An orderly completion
    // closes the channel after the group is quiet. On crash, take over here.
    let mut end = [0];
    input.read_exact(&mut end).ok();
    loop {
        match super::launch::live_group(group, false) {
            Ok(false) => return Ok(()),
            Ok(true) => {}
            Err(e) => eprintln!("Checking the Linux runner group: {e:#}"),
        }
        thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn run_test_monitor() {
    if std::env::var_os("VODKA_TEST_MONITOR").is_some() {
        monitor().unwrap();
    }
}

pub(crate) fn spawn<'a>(
    mut command: Command,
    files: impl Iterator<Item = &'a File>,
) -> io::Result<(Child, Option<ChildStdin>)> {
    let copies = files.map(File::try_clone).collect::<io::Result<Vec<_>>>()?;
    let mut guard = Command::new(std::env::current_exe()?);
    #[cfg(not(test))]
    guard.arg(MONITOR);
    #[cfg(test)]
    guard
        .args([
            "--exact",
            "platform::linux::lease::run_test_monitor",
            "--nocapture",
            "--quiet",
        ])
        .env("VODKA_TEST_MONITOR", "1");
    guard
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    // SAFETY: only fcntl on owned lock descriptors, in the monitor child.
    unsafe {
        guard.pre_exec(move || {
            for file in &copies {
                fcntl_setfd(file, FdFlags::empty())?;
            }
            Ok(())
        });
    }
    let mut guard = guard.spawn()?;
    let control = guard.stdin.take().unwrap();
    let input = std::os::fd::AsFd::as_fd(&control).try_clone_to_owned()?;
    let mut ready = guard.stdout.take().unwrap();
    thread::spawn(move || {
        let _ = guard.wait();
    });
    let mut byte = [0];
    loop {
        ready.read_exact(&mut byte)?;
        if byte == *b"R" {
            break;
        }
    }
    command.process_group(0);
    // SAFETY: getpid and one atomic pipe write are async-signal-safe. The
    // pipe and all lock files still have CLOEXEC in this process.
    unsafe {
        command.pre_exec(move || {
            let pid = getpid().as_raw_pid() as u32;
            if write(&input, &pid.to_ne_bytes())? != 4 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            Ok(())
        });
    }
    Ok((command.spawn()?, Some(control)))
}
