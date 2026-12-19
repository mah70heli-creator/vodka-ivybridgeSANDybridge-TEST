//! Process identity and clocks use the same Windows time bases as the collector.
use anyhow::{Result, ensure};
use std::{
    ffi::c_void,
    fmt::Write,
    io::Read,
    ptr::{null, null_mut},
};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn GetProcessTimes(
        process: *mut c_void,
        created: *mut u64,
        exited: *mut u64,
        kernel: *mut u64,
        user: *mut u64,
    ) -> i32;
    fn GetSystemTimePreciseAsFileTime(now: *mut u64);
    fn FileTimeToSystemTime(time: *const u64, utc: *mut [u16; 8]) -> i32;
    fn QueryPerformanceCounter(value: *mut i64) -> i32;
    fn QueryPerformanceFrequency(value: *mut i64) -> i32;
}

fn utc(time: u64) -> Result<String> {
    let mut parts = [0; 8];
    // SAFETY: FILETIME is two DWORDs and SYSTEMTIME is eight WORDs.
    ensure!(
        unsafe { FileTimeToSystemTime(&time, &mut parts) } != 0,
        "invalid UTC time"
    );
    let [year, month, _, day, hour, minute, second, _] = parts;
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:07}Z",
        time % 10_000_000
    ))
}

pub(super) struct Clock {
    pub start: String,
    frequency: u64,
    last: u64,
}

impl Clock {
    pub fn new() -> Result<Self> {
        let (mut birth, mut exit, mut kernel, mut user, mut hz) = (0, 0, 0, 0, 0);
        // SAFETY: current-process pseudo-handle and separate initialized outputs.
        ensure!(
            unsafe {
                GetProcessTimes(
                    GetCurrentProcess(),
                    &mut birth,
                    &mut exit,
                    &mut kernel,
                    &mut user,
                )
            } != 0,
            "process creation time unavailable"
        );
        // SAFETY: writable LARGE_INTEGER.
        ensure!(
            unsafe { QueryPerformanceFrequency(&mut hz) } != 0 && hz > 0,
            "QPC frequency unavailable"
        );
        Ok(Self {
            start: utc(birth)?,
            frequency: hz as u64,
            last: 0,
        })
    }

    // The output lock covers both sampling and flushing, including tied ticks.
    pub fn stamp(&mut self) -> Result<(u64, String)> {
        let (mut tick, mut now) = (0, 0);
        // SAFETY: writable LARGE_INTEGER and FILETIME outputs.
        unsafe {
            ensure!(
                QueryPerformanceCounter(&mut tick) != 0 && tick >= 0,
                "QPC unavailable"
            );
            GetSystemTimePreciseAsFileTime(&mut now);
        }
        let ns = u64::try_from(tick as u128 * 1_000_000_000 / u128::from(self.frequency))?;
        self.last = ns.max(
            self.last
                .checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("QPC overflow"))?,
        );
        Ok((self.last, utc(now)?))
    }
}

#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptCreateHash(
        algorithm: *mut c_void,
        out: *mut *mut c_void,
        object: *mut u8,
        len: u32,
        secret: *const u8,
        secret_len: u32,
        flags: u32,
    ) -> i32;
    fn BCryptHashData(hash: *mut c_void, data: *const u8, len: u32, flags: u32) -> i32;
    fn BCryptFinishHash(hash: *mut c_void, out: *mut u8, len: u32, flags: u32) -> i32;
    fn BCryptDestroyHash(hash: *mut c_void) -> i32;
}

struct Hash(*mut c_void);
impl Drop for Hash {
    fn drop(&mut self) {
        // SAFETY: uniquely owned handle from BCryptCreateHash.
        unsafe {
            BCryptDestroyHash(self.0);
        }
    }
}

// Use the Windows CNG SHA-256 pseudo-handle as in the NR runtime verifier.
// Stream even large packaged models without retaining their contents.
pub(super) fn sha256(mut input: impl Read) -> Result<String> {
    const SHA256: *mut c_void = 65 as _;
    let mut raw = null_mut();
    // SAFETY: CNG owns its object buffer. No secret or caller storage.
    ensure!(
        unsafe { BCryptCreateHash(SHA256, &mut raw, null_mut(), 0, null(), 0, 0) } >= 0,
        "SHA-256 unavailable"
    );
    let hash = Hash(raw);
    let mut block = vec![0; 64 * 1024];
    loop {
        let n = input.read(&mut block)?;
        if n == 0 {
            break;
        }
        // SAFETY: n bytes just read, bounded by the block size.
        ensure!(
            unsafe { BCryptHashData(hash.0, block.as_ptr(), n as u32, 0) } >= 0,
            "SHA-256 update failed"
        );
    }
    let mut digest = [0u8; 32];
    // SAFETY: exactly 32 writable bytes for SHA-256.
    ensure!(
        unsafe { BCryptFinishHash(hash.0, digest.as_mut_ptr(), 32, 0) } >= 0,
        "SHA-256 finish failed"
    );
    let mut text = String::with_capacity(64);
    for byte in digest {
        write!(text, "{byte:02x}")?;
    }
    Ok(text)
}
