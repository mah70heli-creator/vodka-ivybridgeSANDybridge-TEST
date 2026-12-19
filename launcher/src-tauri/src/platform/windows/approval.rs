//! The single-use approval that binds one elevated PC Setup helper run to
//! the preview the user approved in this launcher, and the lock that keeps
//! two helpers from changing anything at the same time.
//!
//! - The launcher stores the approval in its user's registry, under the
//!   volatile key `HKCU\Software\VODKA\PcSetup\Approvals` (nothing in it
//!   outlives the logon), named by the operation ID. The record holds the
//!   verb, the preview's fingerprint, the runner, an expiry and the SHA-256
//!   of a fresh random nonce. Only the helper's command line carries the
//!   nonce itself.
//! - The helper reads the record through `HKEY_USERS\<SID>`, so it is found
//!   when the prompt was answered with another administrator's password
//!   too. It deletes the record before trusting it (single use: a second
//!   helper with the same arguments finds nothing), and accepts it only
//!   when every field and the nonce match and it has not expired.
//! - The helper holds [`HELPER_LOCK`] from before it consumes the approval
//!   until its transaction ends, so competing helpers never interleave
//!   their restore points or writes.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_USERS, KEY_CREATE_SUB_KEY, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
    REG_OPTION_VOLATILE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW,
    RegOpenKeyExW, RegSetValueExW,
};
use windows::core::{HSTRING, PCWSTR, w};

/// How long an approval stays valid after Apply, the Windows prompt included.
pub(crate) const APPROVAL_TTL_SECS: u64 = 5 * 60;
/// Machine-wide, so helpers of different users and sessions exclude each other.
pub(crate) const HELPER_LOCK: &str = r"Global\VODKA-PcSetup-Helper";
/// How long a helper waits for another one to finish.
pub(crate) const LOCK_WAIT: Duration = Duration::from_secs(30);

const PARENT: PCWSTR = w!(r"Software\VODKA\PcSetup");
const APPROVALS: PCWSTR = w!("Approvals");
const APPROVALS_PATH: &str = r"Software\VODKA\PcSetup\Approvals";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Approval {
    pub(crate) verb: String,
    pub(crate) token: String,
    pub(crate) exe: Option<String>,
    pub(crate) nonce_sha256: String,
    /// Seconds since the Unix epoch.
    pub(crate) expires: u64,
}

fn sha256_hex(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

/// Compares without stopping at the first difference.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Approval {
    pub(crate) fn new(verb: &str, token: &str, exe: Option<&str>, nonce: &str, now: u64) -> Self {
        Self {
            verb: verb.to_owned(),
            token: token.to_owned(),
            exe: exe.map(str::to_owned),
            nonce_sha256: sha256_hex(nonce),
            expires: now.saturating_add(APPROVAL_TTL_SECS),
        }
    }

    /// The helper's arguments match this record exactly, its nonce hashes
    /// to the stored hash, and it is neither expired nor dated further
    /// ahead than an approval can be.
    pub(crate) fn accepts(&self, verb: &str, token: &str, exe: Option<&str>, nonce: &str, now: u64) -> bool {
        let exe_matches = match (self.exe.as_deref(), exe) {
            (None, None) => true,
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        };
        self.verb == verb
            && same(&self.token, token)
            && exe_matches
            && same(&self.nonce_sha256, &sha256_hex(nonce))
            && now <= self.expires
            && self.expires <= now.saturating_add(APPROVAL_TTL_SECS)
    }
}

/// Where approvals are kept. `take` removes the record before returning it,
/// so each one is used at most once.
pub(crate) trait Approvals {
    fn take(&mut self, operation: &str) -> Option<Approval>;
}

/// Consumes the approval for `operation` and checks it against the helper's
/// arguments. A missing, unreadable, mismatched or expired record is refused.
pub(crate) fn consume(
    store: &mut impl Approvals,
    operation: &str,
    verb: &str,
    token: &str,
    exe: Option<&str>,
    nonce: &str,
    now: u64,
) -> bool {
    store.take(operation).is_some_and(|approval| approval.accepts(verb, token, exe, nonce, now))
}

/// `n` random bytes from the system's preferred generator, as hex.
pub(crate) fn random_hex(n: usize) -> Option<String> {
    use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
    let mut bytes = vec![0u8; n];
    // SAFETY: a writable buffer of its own length and no algorithm handle,
    // as BCRYPT_USE_SYSTEM_PREFERRED_RNG requires.
    let status = unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    status.is_ok().then(|| bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// A string SID such as `S-1-5-21-...`, and nothing a registry path could
/// misread.
pub(crate) fn valid_sid(sid: &str) -> bool {
    sid.len() <= 184
        && sid.starts_with("S-1-")
        && !sid.ends_with('-')
        && !sid.contains("--")
        && sid[2..].bytes().all(|b| b.is_ascii_digit() || b == b'-')
}

/// The string SID of the user this process runs as.
pub(crate) fn current_sid() -> Option<String> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::PWSTR;
    // SAFETY: the process's own token, a buffer of the size Windows asked
    // for (u64-aligned for TOKEN_USER), and the string Windows allocated,
    // copied and then freed with LocalFree.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut size = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
        let mut buffer = vec![0u64; (size as usize).div_ceil(8).max(1)];
        let read = GetTokenInformation(token, TokenUser, Some(buffer.as_mut_ptr().cast()), size, &mut size);
        let _ = CloseHandle(token);
        read.ok()?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).ok()?;
        let sid = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        sid.filter(|sid| valid_sid(sid))
    }
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key this opened.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

/// The launcher's side, in its own user's registry.
pub(crate) struct LauncherApprovals;

impl LauncherApprovals {
    fn key() -> Result<Key, u32> {
        let mut parent = HKEY::default();
        // SAFETY: constant names and out handles. The parent is an ordinary
        // key; only the approvals below it are volatile.
        let status = unsafe {
            RegCreateKeyExW(HKEY_CURRENT_USER, PARENT, None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_CREATE_SUB_KEY, None, &mut parent, None)
        };
        if status != ERROR_SUCCESS {
            return Err(status.0);
        }
        let parent = Key(parent);
        let mut key = HKEY::default();
        // SAFETY: as above.
        let status = unsafe {
            RegCreateKeyExW(parent.0, APPROVALS, None, PCWSTR::null(), REG_OPTION_VOLATILE, KEY_SET_VALUE | KEY_QUERY_VALUE, None, &mut key, None)
        };
        if status != ERROR_SUCCESS {
            return Err(status.0);
        }
        Ok(Key(key))
    }

    pub(crate) fn put(operation: &str, approval: &Approval) -> Result<(), u32> {
        let text = serde_json::to_string(approval).map_err(|_| 13u32)?;
        let bytes: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        let key = Self::key()?;
        // SAFETY: an open key, a terminated name and a terminated REG_SZ.
        let status = unsafe { RegSetValueExW(key.0, &HSTRING::from(operation), None, REG_SZ, Some(&bytes)) };
        if status == ERROR_SUCCESS { Ok(()) } else { Err(status.0) }
    }

    /// Removes an approval the helper did not consume (a declined prompt,
    /// a helper that never started). Best effort: it expires anyway.
    pub(crate) fn discard(operation: &str) {
        if let Ok(key) = Self::key() {
            // SAFETY: an open key and a terminated name.
            let _ = unsafe { RegDeleteValueW(key.0, &HSTRING::from(operation)) };
        }
    }
}

/// The helper's side: the launching user's approvals, by SID.
pub(crate) struct HelperApprovals<'a> {
    pub(crate) sid: &'a str,
}

impl Approvals for HelperApprovals<'_> {
    fn take(&mut self, operation: &str) -> Option<Approval> {
        if !valid_sid(self.sid) || operation.is_empty() || !operation.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let path = HSTRING::from(format!(r"{}\{APPROVALS_PATH}", self.sid));
        let name = HSTRING::from(operation);
        let mut key = HKEY::default();
        // SAFETY: a terminated path and an out handle.
        let status = unsafe { RegOpenKeyExW(HKEY_USERS, &path, None, KEY_QUERY_VALUE | KEY_SET_VALUE, &mut key) };
        if status != ERROR_SUCCESS {
            return None;
        }
        let key = Key(key);
        let mut size = 0u32;
        // SAFETY: a size query without a data buffer.
        let status = unsafe { RegGetValueW(key.0, PCWSTR::null(), &name, RRF_RT_REG_SZ, None, None, Some(&mut size)) };
        if status != ERROR_SUCCESS || size as usize > 64 * 1024 {
            return None;
        }
        let mut data = vec![0u16; (size as usize).div_ceil(2) + 1];
        let mut len = (data.len() * 2) as u32;
        // SAFETY: `len` is the writable byte capacity of `data`.
        let status = unsafe {
            RegGetValueW(key.0, PCWSTR::null(), &name, RRF_RT_REG_SZ, None, Some(data.as_mut_ptr().cast()), Some(&mut len))
        };
        // Single use: only a record this helper removed is ever trusted.
        // SAFETY: an open key and a terminated name.
        let removed = unsafe { RegDeleteValueW(key.0, &name) } == ERROR_SUCCESS;
        if status != ERROR_SUCCESS || !removed {
            return None;
        }
        data.truncate(len as usize / 2);
        let text = String::from_utf16(&data).ok()?;
        serde_json::from_str(text.trim_end_matches('\0')).ok()
    }
}

/// Holds the named helper lock until dropped, on the thread that took it.
pub(crate) struct HelperLock(HANDLE);

impl Drop for HelperLock {
    fn drop(&mut self) {
        use windows::Win32::System::Threading::ReleaseMutex;
        // SAFETY: the mutex this thread owns, then its handle.
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

/// Takes the named lock, waiting up to `wait` for another holder. A lock
/// left by a helper that crashed (abandoned) is taken over: each
/// transaction checks the live state again anyway.
pub(crate) fn lock(name: &str, wait: Duration) -> Option<HelperLock> {
    use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
    // SAFETY: default security, not owned yet, a terminated name.
    let handle = unsafe { CreateMutexW(None, false, &HSTRING::from(name)) }.ok()?;
    let millis = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX - 1);
    // SAFETY: the handle just created; closed here unless the lock owns it.
    match unsafe { WaitForSingleObject(handle, millis) } {
        WAIT_OBJECT_0 | WAIT_ABANDONED => Some(HelperLock(handle)),
        _ => {
            // SAFETY: as above.
            let _ = unsafe { CloseHandle(handle) };
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const NONCE: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    const EXE: &str = r"D:\VODKA\vodka.exe";

    #[derive(Default)]
    struct Memory(Vec<(String, Approval)>);

    impl Approvals for Memory {
        fn take(&mut self, operation: &str) -> Option<Approval> {
            let index = self.0.iter().position(|(op, _)| op == operation)?;
            Some(self.0.remove(index).1)
        }
    }

    #[test]
    fn an_approval_is_single_use_and_bound_to_every_argument() {
        let now = 1_000_000;
        let mut store = Memory::default();
        store.0.push(("op1".into(), Approval::new("dxr-apply", TOKEN, Some(EXE), NONCE, now)));
        // Only the hash of the nonce is stored.
        assert!(!serde_json::to_string(&store.0[0].1).unwrap().contains(NONCE));
        assert!(consume(&mut store, "op1", "dxr-apply", TOKEN, Some(&EXE.to_uppercase()), NONCE, now + 10));
        // Consumed: a replay with the same arguments finds nothing.
        assert!(!consume(&mut store, "op1", "dxr-apply", TOKEN, Some(EXE), NONCE, now + 10));

        let fresh = || Approval::new("pagefile-apply", TOKEN, None, NONCE, now);
        let other_token = TOKEN.replace('0', "1");
        let other_nonce = NONCE.replace('f', "e");
        for (verb, token, exe, nonce, at, why) in [
            ("pagefile-restore", TOKEN, None, NONCE, now, "verb"),
            ("pagefile-apply", other_token.as_str(), None, NONCE, now, "fingerprint"),
            ("pagefile-apply", TOKEN, Some(EXE), NONCE, now, "runner"),
            ("pagefile-apply", TOKEN, None, other_nonce.as_str(), now, "nonce"),
            ("pagefile-apply", TOKEN, None, NONCE, now + APPROVAL_TTL_SECS + 1, "expired"),
        ] {
            let mut store = Memory(vec![("op".into(), fresh())]);
            assert!(!consume(&mut store, "op", verb, token, exe, nonce, at), "{why}");
            // A refused record is consumed too.
            assert!(store.0.is_empty(), "{why}");
        }
        // A record dated further ahead than any approval can be.
        let mut future = fresh();
        future.expires = now + 10 * APPROVAL_TTL_SECS;
        assert!(!future.accepts("pagefile-apply", TOKEN, None, NONCE, now));
        assert!(fresh().accepts("pagefile-apply", TOKEN, None, NONCE, now + APPROVAL_TTL_SECS));
        // Another operation's record is not this one.
        let mut store = Memory(vec![("op".into(), fresh())]);
        assert!(!consume(&mut store, "other", "pagefile-apply", TOKEN, None, NONCE, now));
        assert_eq!(store.0.len(), 1);
    }

    #[test]
    fn sids_and_random_values_are_checked() {
        for good in ["S-1-5-21-1004336348-1177238915-682003330-512", "S-1-5-18"] {
            assert!(valid_sid(good), "{good}");
        }
        for bad in ["", "S-1-", "S-1-5--1", r"S-1-5\..\x", "S-1-5-21 ", "s-1-5-18", "X-1-5-18"] {
            assert!(!valid_sid(bad), "{bad}");
        }
        assert!(current_sid().is_some_and(|sid| valid_sid(&sid)));
        let (a, b) = (random_hex(32).unwrap(), random_hex(32).unwrap());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }

    #[test]
    fn a_second_helper_waits_for_the_first_one() {
        use std::sync::mpsc::channel;
        // A name of this test's own, so a real helper is never involved.
        let name = format!(r"Local\VODKA-PcSetup-Test-{}", random_hex(8).unwrap());
        let (held, wait_held) = channel();
        let (release, wait_release) = channel::<()>();
        let first = {
            let name = name.clone();
            std::thread::spawn(move || {
                let lock = lock(&name, Duration::from_secs(5)).expect("first lock");
                held.send(()).unwrap();
                wait_release.recv().unwrap();
                drop(lock);
            })
        };
        wait_held.recv().unwrap();
        assert!(lock(&name, Duration::from_millis(50)).is_none());
        release.send(()).unwrap();
        first.join().unwrap();
        assert!(lock(&name, Duration::from_secs(5)).is_some());
    }
}
