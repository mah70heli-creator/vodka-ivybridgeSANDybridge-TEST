//! Stream the pinned file through Windows CNG, without loading a model or
//! copying an entire model into memory. Accept only the launcher's pinned
//! openNR 310.9.16.0 package (larpcity/larp#3157, 31cad6e).
use std::ffi::c_void;
use std::io::Read;
use std::ptr::{null, null_mut};

const OPENNR_310_9_16: &str = "CDFA6C1EC784867182164C7836F324F087B5C9F374D0C9FE46F54999FEABF3ED";

pub(super) fn allowed(digest: &str) -> bool {
    digest == OPENNR_310_9_16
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
        // SAFETY: the unique handle from BCryptCreateHash.
        unsafe { BCryptDestroyHash(self.0) };
    }
}

pub(super) fn sha256(mut reader: impl Read) -> Option<String> {
    use std::fmt::Write;
    // Windows 10+ pseudo-handle (bcrypt.h). CNG owns the hash object buffer.
    const BCRYPT_SHA256_ALG_HANDLE: *mut c_void = 65 as _;
    let mut raw = null_mut();
    // SAFETY: writable output, no caller storage or key.
    if unsafe {
        BCryptCreateHash(
            BCRYPT_SHA256_ALG_HANDLE,
            &mut raw,
            null_mut(),
            0,
            null(),
            0,
            0,
        )
    } < 0
    {
        return None;
    }
    let hash = Hash(raw);
    let mut buf = vec![0; 256 * 1024];
    loop {
        let len = reader.read(&mut buf).ok()?;
        if len == 0 {
            break;
        }
        // SAFETY: the first len bytes were filled by this read.
        if unsafe { BCryptHashData(hash.0, buf.as_ptr(), len as u32, 0) } < 0 {
            return None;
        }
    }
    let mut bytes = [0u8; 32];
    // SAFETY: a SHA-256 hash and exactly 32 writable bytes.
    if unsafe { BCryptFinishHash(hash.0, bytes.as_mut_ptr(), 32, 0) } < 0 {
        return None;
    }
    let mut hex = String::with_capacity(64);
    for byte in bytes {
        write!(&mut hex, "{byte:02X}").ok()?;
    }
    Some(hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_launchers_310_9_16_build_is_trusted() {
        let digest = "CDFA6C1EC784867182164C7836F324F087B5C9F374D0C9FE46F54999FEABF3ED";
        assert!(allowed(digest));
        assert!(!allowed(&digest[..63]));
        assert!(!allowed(&format!("{}0", &digest[..63])));
        // Legacy 310.8 is outside the launcher's trust boundary.
        assert!(!allowed(
            "E67DEE209320CDAFE0E93E45675D7AA34323A53ACC57A72B2E40A181581C989A"
        ));
        assert!(!allowed(
            "2BC19BC09A7B89DD44F73E2AC0108FCC586E2154BDD0830F242F4F040E28789F"
        ));
        assert_eq!(
            sha256(&b"abc"[..]).unwrap(),
            "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"
        );
        let mut data = vec![b'a'; 1_000_000];
        let original = sha256(&data[..]).unwrap();
        assert_eq!(
            original,
            "CDC76E5C9914FB9281A1C7E284D73E67F1809A48A497200E046D39CCC7112CD0"
        );
        data[999_999] ^= 1;
        let changed = sha256(&data[..]).unwrap();
        assert_ne!(changed, original);
        assert!(!allowed(&changed));
    }
}
