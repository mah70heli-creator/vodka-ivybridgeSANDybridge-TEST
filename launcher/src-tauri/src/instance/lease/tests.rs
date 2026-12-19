use super::*;
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::Stdio,
    time::{Duration, Instant},
};

#[test]
fn existing_lock_prefers_write_access_and_can_fall_back_to_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(LOCK);
    fs::write(&path, b"existing").unwrap();
    let writable = lock_install(dir.path()).unwrap();
    (&writable.file).write_all(b"verified").unwrap();
    drop(writable);
    assert_eq!(fs::read(&path).unwrap(), b"verified");

    // Inject permission denial even when the test user is root.
    let mut attempts = Vec::new();
    let mut readonly = open_with(|write| {
        attempts.push(write);
        if write {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        File::open(&path)
    })
    .unwrap();
    assert_eq!(attempts, [true, false]);
    assert!(readonly.write_all(b"x").is_err());
    readonly.try_lock().unwrap();
    assert!(lock_install(dir.path()).is_err());
}

fn wait_until(mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "Timed out waiting for stub process"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn surviving_child_excludes_play_update_and_new_owner_after_supervisor_crash() {
    const ROLE: &str = "VODKA_TEST_LEASE_ROLE";
    const DIR: &str = "VODKA_TEST_LEASE_DIR";
    let command = |role: &str, dir: &Path| {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", std::thread::current().name().unwrap()])
            .env(ROLE, role)
            .env(DIR, dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        cmd
    };
    if let Some(role) = std::env::var_os(ROLE) {
        let dir = PathBuf::from(std::env::var_os(DIR).unwrap());
        #[cfg(target_os = "linux")]
        if role == "helper" {
            fs::write(dir.join("helper-ready"), []).unwrap();
            wait_until(|| dir.join("helper-exit").exists());
            fs::write(dir.join("helper-finished"), []).unwrap();
            return;
        }
        if role == "child" {
            #[cfg(target_os = "linux")]
            {
                use std::os::unix::process::CommandExt;
                // Model a persistent Wine server that leaves the runner group.
                let mut helper = command("helper", &dir)
                    .process_group(0)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                std::thread::spawn(move || {
                    let _ = helper.wait();
                });
                wait_until(|| dir.join("helper-ready").exists());
            }
            fs::write(dir.join("ready"), []).unwrap();
            wait_until(|| dir.join("ping").exists());
            fs::write(dir.join("alive"), []).unwrap();
            wait_until(|| dir.join("exit").exists());
            return;
        }
        let mut locks = lock_install_pair(&dir.join("runtime"), &dir.join("launcher/app"))
            .unwrap()
            .for_runner(&dir)
            .unwrap();
        let mut child = locks.spawn(command("child", &dir)).unwrap();
        child.wait().unwrap();
        panic!("The supervisor should have been terminated first");
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let root = dir.join("runtime");
    let launcher = dir.join("launcher/app");
    fs::create_dir(&root).unwrap();
    fs::create_dir(launcher.parent().unwrap()).unwrap();
    let mut supervisor = command("supervisor", dir).spawn().unwrap();
    wait_until(|| dir.join("ready").exists());
    supervisor.kill().unwrap();
    supervisor.wait().unwrap();
    fs::write(dir.join("ping"), []).unwrap();
    wait_until(|| dir.join("alive").exists());

    // These are the same acquisition paths used in register, Runner::start
    // and UpdateTarget::apply. Both roots must also be protected separately.
    let update = || lock_install_pair(&root, &launcher);
    let play = || update()?.for_runner(dir);
    assert!(user_session(dir).is_err());
    assert!(lock_install(&root).is_err());
    assert!(lock_install(launcher.parent().unwrap()).is_err());
    assert_eq!(play().unwrap_err().to_string(), BUSY);
    assert_eq!(update().unwrap_err().to_string(), BUSY);
    fs::write(dir.join("exit"), []).unwrap();
    wait_until(|| play().is_ok());
    assert!(update().is_ok());
    #[cfg(target_os = "linux")]
    {
        // Prove that exclusion ended while the detached helper was still alive.
        assert!(!dir.join("helper-finished").exists());
        fs::write(dir.join("helper-exit"), []).unwrap();
        wait_until(|| dir.join("helper-finished").exists());
    }
}
