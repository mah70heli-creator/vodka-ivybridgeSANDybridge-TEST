//! Check the runtime's CPU baseline before executing it, including PC Setup's
//! automatic profile query. Custom builds may target a different baseline.
use std::io::{self, Read};
use std::path::Path;

const V3_MARKER: &[u8] = b"VODKA-CPU:x86-64-v3;";

#[cfg(target_arch = "x86_64")]
fn unavailable() -> Vec<&'static str> {
    // Matches rustc --print cfg -C target-cpu=x86-64-v3 over the x64 baseline.
    // Rust checks usable AVX state, including operating system support.
    macro_rules! detect {
        ($($feature:tt),+) => {
            [$(($feature, std::is_x86_feature_detected!($feature))),+]
        };
    }
    detect!(
        "avx2",
        "avx",
        "bmi1",
        "bmi2",
        "f16c",
        "fma",
        "lzcnt",
        "movbe",
        "xsave",
        "sse3",
        "ssse3",
        "sse4.1",
        "sse4.2",
        "popcnt",
        "cmpxchg16b"
    )
    .into_iter()
    .filter_map(|(name, present)| (!present).then_some(name))
    .collect()
}

#[cfg(not(target_arch = "x86_64"))]
fn unavailable() -> Vec<&'static str> {
    // A translated Windows x64 process may expose different capabilities.
    Vec::new()
}

fn marked_v3(mut reader: impl Read) -> io::Result<bool> {
    // Keep the tail of every read so even a split marker can be recognized.
    let mut buf = vec![0; 64 * 1024];
    let mut carry = 0;
    loop {
        let n = reader.read(&mut buf[carry..])?;
        if n == 0 {
            return Ok(false);
        }
        let end = carry + n;
        if buf[..end]
            .windows(V3_MARKER.len())
            .any(|bytes| bytes == V3_MARKER)
        {
            return Ok(true);
        }
        carry = end.min(V3_MARKER.len() - 1);
        buf.copy_within(end - carry..end, 0);
    }
}

fn check(
    missing: &[&str],
    inspect: impl FnOnce() -> io::Result<bool>,
    allow_unsupported: bool,
) -> Option<String> {
    // Explicit opt-in lets users of an instruction-translation build get past
    // the launcher's conservative baseline guard. The runtime may still fail
    // if the selected executable does not actually translate missing features.
    if allow_unsupported || missing.is_empty() || !inspect().unwrap_or(false) {
        return None;
    }
    Some(format!(
        "This build needs an x86-64-v3 CPU. Unavailable features: {}.",
        missing.join(", ").to_ascii_uppercase()
    ))
}

pub fn incompatibility(exe: &Path) -> Option<String> {
    let allow_unsupported = std::env::var("VODKA_ALLOW_UNSUPPORTED_CPU")
        .is_ok_and(|value| value == "1");
    check(
        &unavailable(),
        || marked_v3(std::fs::File::open(exe)?),
        allow_unsupported,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_cpu_only_blocks_identified_v3_runners() {
        assert_eq!(
            check(&["avx2", "bmi1"], || marked_v3(V3_MARKER), false).as_deref(),
            Some("This build needs an x86-64-v3 CPU. Unavailable features: AVX2, BMI1.")
        );
        assert!(check(&["bmi2"], || marked_v3(&b"VODKA-CPU:x86-64-v2;"[..]), false).is_none());
        assert!(check(&["avx2"], || Err(io::ErrorKind::PermissionDenied.into()), false).is_none());
        assert!(check(&[], || panic!("checked a supported CPU"), false).is_none());
    }

    #[test]
    fn explicit_override_bypasses_only_the_launcher_preflight() {
        assert!(check(&["avx2", "f16c"], || marked_v3(V3_MARKER), true).is_none());
    }

    #[test]
    fn recognizes_markers_crossing_a_read_boundary() {
        let mut bytes = vec![0; 64 * 1024 - 4];
        bytes.extend_from_slice(V3_MARKER);
        assert!(marked_v3(bytes.as_slice()).unwrap());
        bytes.pop();
        assert!(!marked_v3(bytes.as_slice()).unwrap());
    }
}
