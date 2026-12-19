//! Read-only PCIe and CPU-visible VRAM diagnostics. Adapted from joshdude/PengVIn
//! (GPL-3.0-or-later), apps/pengvin/src/run/bus.rs, 9293224623de3e6800214d2cdaad20cc475cdb5d.
//! https://git.gtahub.st/joshdude/PengVIn
use crate::pcsetup::{Check, Status};
use std::{
    fs,
    path::{Path, PathBuf},
};

const MIB: u64 = 1 << 20;

pub(super) struct Adapter {
    device: PathBuf,
    label: String,
    memory: u64,
    bar: usize,
}

// Use the framebuffer BAR specifically. A missing BAR must not turn a small
// register mapping, ROM or virtual function into a false ReBAR warning.
fn aperture(device: &Path, index: usize) -> Option<u64> {
    let resources = fs::read_to_string(device.join("resource")).ok()?;
    let mut words = resources.lines().nth(index)?.split_whitespace();
    let mut hex = || u64::from_str_radix(words.next()?.trim_start_matches("0x"), 16).ok();
    let (start, end, flags) = (hex()?, hex()?, hex()?);
    if flags & 0x200 == 0 || start == 0 || end <= start {
        return None;
    }
    let bytes = end - start + 1;
    (bytes >= MIB && bytes.is_power_of_two()).then_some(bytes)
}

fn link(path: &Path) -> (String, bool) {
    let width = |name| {
        fs::read_to_string(path.join(name))
            .ok()?
            .trim()
            .parse::<u8>()
            .ok()
            .filter(|n| matches!(n, 1 | 2 | 4 | 8 | 12 | 16 | 32))
    };
    let current = width("current_link_width");
    let max = width("max_link_width");
    let lanes = |n: Option<u8>| n.map_or("unknown".into(), |n| format!("x{n}"));
    let mut detail = format!("{} (max {})", lanes(current), lanes(max));
    // Idle speed and endpoint width can drop by design while the GPU is idle.
    let speed = |name| {
        let text = fs::read_to_string(path.join(name)).ok()?;
        let (value, _) = text.split_once(" GT/s")?;
        let rate = value.parse::<f32>().ok()?;
        (rate.is_finite() && rate > 0.0).then_some(rate)
    };
    if let Some(rate) = speed("current_link_speed") {
        detail.push_str(&format!(" at {rate} GT/s"));
        if let Some(max) = speed("max_link_speed") {
            detail.push_str(&format!(" (max {max} GT/s)"));
        }
    }
    (
        detail,
        matches!((current, max), (Some(c), Some(m)) if c < m),
    )
}

pub(super) fn adapter(
    device: &Path,
    vendor: u32,
    model: Option<&str>,
    vram: Option<usize>,
    card: &str,
) -> Option<Adapter> {
    // Driver reservations can put an 8 GiB board just below its nominal size.
    let memory = vram? as u64;
    if memory < 7680 * MIB {
        return None;
    }
    let model = model?;
    let bar = match vendor {
        0x10de if model.to_ascii_uppercase().contains("RTX") => 1,
        0x1002 if crate::hardware::architecture(Some(model)).starts_with("rdna") => 0,
        _ => return None,
    };
    Some(Adapter {
        device: device.to_owned(),
        label: format!("{card} {model}"),
        memory,
        bar,
    })
}

// Re-read negotiated link data on every Health refresh.
fn inspect(adapter: &Adapter) -> (String, bool) {
    let Adapter {
        device,
        label,
        memory,
        bar,
    } = adapter;
    let (width, narrow_endpoint) = link(device);
    let mut warn = false;
    let mut detail = if narrow_endpoint {
        format!("{label}: PCIe {width} (may drop while idle; recheck under load)")
    } else {
        format!("{label}: PCIe {width}")
    };
    // Each physical link is reported twice. Compare the GPU and each switch
    // uplink against its own maximum, never an x8 GPU against an x16 slot.
    if let Ok(real) = device.canonicalize() {
        let bridges = real.ancestors().skip(1).take_while(|dir| {
            fs::read_to_string(dir.join("class")).is_ok_and(|s| s.trim().starts_with("0x0604"))
        });
        for bridge in bridges.skip(1).step_by(2) {
            let (width, narrow) = link(bridge);
            detail.push_str(&format!(", upstream {width}"));
            warn |= narrow;
        }
    }
    match aperture(device, *bar) {
        Some(bytes) => {
            detail.push_str(&format!(", CPU-visible VRAM BAR {} MiB", bytes / MIB));
            if bytes < *memory {
                detail.push_str(" (restricted, check Resizable BAR)");
                warn = true;
            }
        }
        None => detail.push_str(", CPU-visible VRAM BAR unknown"),
    }
    (detail, warn)
}

pub(super) fn check(adapters: &[Adapter]) -> Option<Check> {
    if adapters.is_empty() {
        return None;
    }
    let mut details = Vec::new();
    let mut status = Status::Info;
    for adapter in adapters {
        let (detail, warn) = inspect(adapter);
        details.push(detail);
        if warn {
            status = Status::Warn;
        }
    }
    details.sort_unstable();
    Some(Check::new(
        "pcie",
        "PCIe and Resizable BAR",
        status,
        format!("{}. Guest selection unverified.", details.join(". ")),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rtx(device: &Path) -> Adapter {
        adapter(
            device,
            0x10de,
            Some("NVIDIA GeForce RTX 3070"),
            Some(8188 << 20),
            "card0",
        )
        .unwrap()
    }

    fn link_files(device: &Path, current: u8, max: u8) {
        fs::write(device.join("current_link_width"), format!("{current}\n")).unwrap();
        fs::write(device.join("max_link_width"), max.to_string()).unwrap();
    }

    fn resources(device: &Path, mib: u64) {
        let start = 0x4_0000_0000u64;
        let end = start + mib * MIB - 1;
        fs::write(
            device.join("resource"),
            format!("0x80000000 0x80ffffff 0x40200\n{start:#018x} {end:#018x} 0x14220c\n0 0 0\n"),
        )
        .unwrap();
    }

    #[test]
    fn small_bar_warns_and_refresh_detects_full_bar_and_healthy_width() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        let cards = [rtx(d)];
        link_files(d, 16, 16);
        fs::write(d.join("current_link_speed"), "2.5 GT/s PCIe\n").unwrap();
        fs::write(d.join("max_link_speed"), "16.0 GT/s PCIe\n").unwrap();
        resources(d, 256);
        let restricted = check(&cards).unwrap();
        assert_eq!(restricted.status, Status::Warn);
        assert!(restricted.detail.contains("256 MiB (restricted"));
        assert!(restricted.fix.is_none() && !restricted.admin);
        resources(d, 8192);
        let full = check(&cards).unwrap();
        assert_eq!(full.status, Status::Info);
        assert!(
            full.detail
                .contains("x16 (max x16) at 2.5 GT/s (max 16 GT/s)")
        );
        assert!(full.detail.contains("8192 MiB"));
        assert!(!full.detail.contains("restricted"));
    }

    #[test]
    fn narrow_gpu_reports_info_with_idle_note_without_bar_data() {
        let t = tempfile::tempdir().unwrap();
        link_files(t.path(), 4, 16);
        let result = check(&[rtx(t.path())]).unwrap();
        assert_eq!(result.status, Status::Info);
        assert!(result.detail.contains("PCIe x4 (max x16) (may drop while idle; recheck under load)"));
        assert!(result.detail.contains("BAR unknown"));
    }

    #[test]
    fn switch_uplink_is_distinct_from_the_slot_and_endpoint() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("root");
        let up = root.join("up");
        let down = up.join("down");
        let device = down.join("card");
        fs::create_dir_all(&device).unwrap();
        for port in [&root, &up, &down] {
            fs::write(port.join("class"), "0x060400\n").unwrap();
            link_files(port, 8, 16);
        }
        link_files(&device, 8, 8);
        link_files(&up, 8, 8);
        let cards = [rtx(&device)];
        assert_eq!(check(&cards).unwrap().status, Status::Info);
        link_files(&up, 4, 16);
        let result = check(&cards).unwrap();
        assert_eq!(result.status, Status::Warn);
        assert!(result.detail.contains("upstream x4 (max x16)"));
    }

    #[test]
    fn absent_unreadable_and_invalid_sysfs_stay_unknown() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        let cards = [rtx(d)];
        let missing = check(&cards).unwrap();
        assert_eq!(missing.status, Status::Info);
        assert!(missing.detail.contains("PCIe unknown (max unknown)"));
        assert!(missing.detail.contains("BAR unknown"));
        fs::create_dir(d.join("resource")).unwrap();
        fs::write(d.join("current_link_width"), [0xff]).unwrap();
        fs::write(d.join("max_link_width"), "16").unwrap();
        assert_eq!(check(&cards).unwrap().status, Status::Info);
        fs::remove_dir(d.join("resource")).unwrap();
        link_files(d, 0, 16);
        for bad in [
            "",
            "broken",
            "0 0 0",
            "0 ffffffffffffffff 200",
            "200 100 200",
            "100000 1fffff 100",
        ] {
            fs::write(d.join("resource"), format!("100000 1fffff 200\n{bad}\n")).unwrap();
            let result = check(&cards).unwrap();
            assert_eq!(result.status, Status::Info);
            assert!(result.detail.contains("BAR unknown"));
        }
    }

    #[test]
    fn unknown_models_and_insufficient_memory_are_not_diagnosed() {
        for (vendor, model, memory) in [
            (0x1002, "Radeon RX 5700", Some(8192)),
            (0x10de, "GeForce GTX 1080", Some(8192)),
            (0x10de, "GeForce RTX 3060", Some(6144)),
            (0x1002, "Radeon RX 6800", None),
        ] {
            assert!(
                adapter(
                    Path::new("."),
                    vendor,
                    Some(model),
                    memory.map(|m| m << 20),
                    "card0"
                )
                .is_none()
            );
        }
        assert!(check(&[]).is_none());
    }
}
