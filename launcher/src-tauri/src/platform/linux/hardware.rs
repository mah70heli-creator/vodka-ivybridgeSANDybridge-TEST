//! Read-only fallback for native Linux. List every DRM card because its index
//! cannot tell us which one Wine selected. Kernel versions are not Mesa versions.
use crate::hardware::Hardware;
use std::{fs, path::Path};

#[cfg(target_os = "linux")]
use super::bus;
// Windows includes this file directly for the DRM fixture tests.
#[cfg(all(windows, test))]
#[path = "bus.rs"]
mod bus;

#[derive(Default)]
pub(super) struct Inventory {
    pub(super) count: usize,
    has_nvidia: bool,
    buses: Vec<bus::Adapter>,
}

impl Inventory {
    pub(super) fn bus_check(&self) -> Option<crate::pcsetup::Check> {
        bus::check(&self.buses)
    }
}

// Generic amdgpu PCI IDs can cover several products. Match the PCI revision
// against the host's libdrm table when sysfs has no marketing name.
fn amd_model(root: &Path, device: &Path, id: &str) -> Option<String> {
    if let Ok(name) = fs::read_to_string(device.join("product_name"))
        && name.contains("RX")
    {
        return Some(name.trim().to_owned());
    }
    let hex = |s: &str| u16::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok();
    let revision = hex(&fs::read_to_string(device.join("revision")).ok()?)?;
    let ids = fs::read_to_string(root.join("usr/share/libdrm/amdgpu.ids")).ok()?;
    ids.lines().find_map(|line| {
        let mut fields = line.splitn(3, ',').map(str::trim);
        if fields.next()?.eq_ignore_ascii_case(id) && hex(fields.next()?)? == revision {
            return Some(fields.next()?.to_owned());
        }
        None
    })
}

fn describe(hardware: &mut Hardware, root: &Path, nvidia: &str) -> Inventory {
    let mut inventory = Inventory::default();
    if let Ok(os) = fs::read_to_string(root.join("etc/os-release"))
        && let Some(name) = os
            .lines()
            .find_map(|line| line.strip_prefix("PRETTY_NAME="))
    {
        hardware.os = name.trim_matches('"').to_owned();
    }
    let Ok(entries) = fs::read_dir(root.join("sys/class/drm")) else {
        return inventory;
    };
    let mut cards = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name
            .strip_prefix("card")
            .is_some_and(|s| s.parse::<u32>().is_ok())
        {
            continue;
        }
        let device = entry.path().join("device");
        let Ok(info) = fs::read_to_string(device.join("uevent")) else {
            continue;
        };
        let field = |key: &str| info.lines().find_map(|line| line.strip_prefix(key));
        let Some(pci) = field("PCI_ID=") else {
            continue;
        };
        let Some((vendor, id)) = pci.split_once(':') else {
            continue;
        };
        if ![vendor, id]
            .iter()
            .all(|v| v.len() == 4 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            continue;
        }
        let Ok(vendor) = u32::from_str_radix(vendor, 16) else {
            continue;
        };
        inventory.has_nvidia |= vendor == 0x10de;
        let driver = field("DRIVER=").unwrap_or("unknown");
        let version = fs::read_to_string(device.join("driver/module/version")).unwrap_or_default();
        let slot = field("PCI_SLOT_NAME=").unwrap_or_default();
        let gpu = nvidia.lines().find_map(|line| {
            let mut fields = line.split(',').map(str::trim);
            let address = fields.next()?;
            if vendor != 0x10de
                || slot.is_empty()
                || !address
                    .trim_start_matches('0')
                    .eq_ignore_ascii_case(slot.trim_start_matches('0'))
            {
                return None;
            }
            Some((
                fields.next()?,
                fields
                    .next()?
                    .parse::<usize>()
                    .ok()?
                    .checked_mul(1024 * 1024)?,
            ))
        });
        let vram = gpu
            .map(|(_, v)| v)
            .or_else(|| {
                fs::read_to_string(device.join("mem_info_vram_total"))
                    .ok()?
                    .trim()
                    .parse()
                    .ok()
            })
            .filter(|v| *v > 0);
        let amd = if vendor == 0x1002 {
            amd_model(root, &device, id)
        } else {
            None
        };
        let model = gpu.map(|(name, _)| name).or(amd.as_deref());
        inventory
            .buses
            .extend(bus::adapter(&device, vendor, model, vram, &name));
        // Keep the additional model lookup local to Health. The shared GPU
        // label also drives architecture-dependent launch settings.
        let label = gpu.map_or_else(
            || format!("{name} PCI {pci}"),
            |(label, _)| format!("{name} {label}"),
        );
        cards.push((
            label,
            format!("{name} kernel {driver} {}", version.trim())
                .trim_end()
                .to_owned(),
            Some(vendor),
            vram,
        ));
    }
    inventory.count = cards.len();
    if let [(name, _, vendor, vram)] = cards.as_slice() {
        hardware.arch = crate::hardware::architecture(Some(name));
        hardware.vendor_id = *vendor;
        hardware.vram_bytes = *vram;
    }
    if !cards.is_empty() {
        cards.sort();
        let (gpus, drivers): (Vec<_>, Vec<_>) =
            cards.into_iter().map(|(g, d, _, _)| (g, d)).unzip();
        hardware.gpu = Some(gpus.join(", "));
        hardware.driver = Some(drivers.join(", "));
    }
    inventory
}

fn empty_hardware() -> Hardware {
    Hardware {
        arch: "unknown".into(),
        gpu: None,
        vendor_id: None,
        vram_bytes: None,
        display_width: None,
        display_height: None,
        logical_cores: std::thread::available_parallelism().map_or(1, usize::from),
        os: std::env::consts::OS.to_owned(),
        driver: None,
        driver_version: None,
        additional_adapters: vec![],
    }
}

#[test]
fn linux_facts_skip_connectors_and_exclude_unrelated_device_fields() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut hw = empty_hardware();
    describe(&mut hw, root, "");
    assert!(hw.gpu.is_none());
    fs::create_dir(root.join("etc")).unwrap();
    fs::write(root.join("etc/os-release"), "PRETTY_NAME=\"Test Linux\"\n").unwrap();
    for name in ["card0", "card1", "card0-HDMI-A-1"] {
        let device = root.join("sys/class/drm").join(name).join("device");
        fs::create_dir_all(device.join("driver/module")).unwrap();
        fs::write(
            device.join("uevent"),
            "DRIVER=test\nPCI_ID=1002:1234\nSERIAL=private\n",
        )
        .unwrap();
        fs::write(device.join("driver/module/version"), "1.2.3\n").unwrap();
    }
    describe(&mut hw, root, "");
    assert_eq!(hw.os, "Test Linux");
    assert_eq!(hw.gpu.unwrap(), "card0 PCI 1002:1234, card1 PCI 1002:1234");
    assert_eq!(
        hw.driver.unwrap(),
        "card0 kernel test 1.2.3, card1 kernel test 1.2.3"
    );
}

#[cfg(target_os = "linux")]
fn probe() -> (Hardware, Inventory) {
    let mut hardware = empty_hardware();
    let root = Path::new("/");
    let mut inventory = describe(&mut hardware, root, "");
    if inventory.has_nvidia {
        let mut cmd = std::process::Command::new("/usr/bin/nvidia-smi");
        cmd.args([
            "--query-gpu=pci.bus_id,name,memory.total",
            "--format=csv,noheader,nounits",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
        if let Ok(mut child) = cmd.spawn() {
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(750);
            while matches!(child.try_wait(), Ok(None)) && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill();
            }
            if let Ok(out) = child.wait_with_output()
                && out.status.success()
            {
                inventory = describe(&mut hardware, root, &String::from_utf8_lossy(&out.stdout));
            }
        }
    }
    if let Ok(kernel) = fs::read_to_string("/proc/sys/kernel/osrelease") {
        hardware
            .os
            .push_str(&format!(" (kernel {})", kernel.trim()));
    }
    (hardware, inventory)
}

#[cfg(target_os = "linux")]
pub(super) fn cached() -> &'static (Hardware, Inventory) {
    static CACHE: std::sync::OnceLock<(Hardware, Inventory)> = std::sync::OnceLock::new();
    CACHE.get_or_init(probe)
}
#[cfg(target_os = "linux")]
pub fn detect() -> Hardware {
    cached().0.clone()
}

#[test]
fn vram_is_correlated_by_pci_address() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("sys/class/drm/card1/device");
    fs::create_dir_all(&d).unwrap();
    fs::write(
        d.join("uevent"),
        "PCI_ID=10DE:1234\nPCI_SLOT_NAME=0000:04:00.0\n",
    )
    .unwrap();
    let mut h = empty_hardware();
    assert_eq!(
        describe(
            &mut h,
            t.path(),
            "00000000:01:00.0, Other, 1024\n00000000:04:00.0, Card, 4096"
        )
        .count,
        1
    );
    assert_eq!(h.vram_bytes, Some(4096 * 1024 * 1024));
    assert!(h.gpu.unwrap().contains("Card"));
}

#[test]
fn mixed_cards_keep_bus_reports_separate_and_guest_unselected() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let amd = root.join("sys/class/drm/card1/device");
    let nv = root.join("sys/class/drm/card0/device");
    let drm = root.join("usr/share/libdrm");
    for d in [&amd, &nv, &drm] {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(amd.join("uevent"), "PCI_ID=1002:73BF\n").unwrap();
    fs::write(amd.join("revision"), "0xc3\n").unwrap();
    fs::write(
        drm.join("amdgpu.ids"),
        "# test\n73BF, C2, Other\n73BF,\tC3,\tAMD Radeon RX 6800\n",
    )
    .unwrap();
    fs::write(amd.join("mem_info_vram_total"), "17179869184").unwrap();
    fs::write(amd.join("resource"), "0x100000000 0x10fffffff 0x14220c\n").unwrap();
    let mut single = empty_hardware();
    assert!(describe(&mut single, root, "").bus_check().is_some());
    assert_eq!(single.gpu.as_deref(), Some("card1 PCI 1002:73BF"));
    assert_eq!(single.arch, "unknown");
    fs::write(
        nv.join("uevent"),
        "PCI_ID=10DE:1234\nPCI_SLOT_NAME=0000:04:00.0\n",
    )
    .unwrap();
    fs::write(nv.join("current_link_width"), "8").unwrap();
    fs::write(nv.join("max_link_width"), "8").unwrap();
    let mut hw = empty_hardware();
    assert!(describe(&mut hw, root, "").has_nvidia);
    let inventory = describe(
        &mut hw,
        root,
        "00000000:04:00.0, NVIDIA GeForce RTX 3070, 8192",
    );
    let check = inventory.bus_check().unwrap();
    assert_eq!(inventory.count, 2);
    assert_eq!(check.status, crate::pcsetup::Status::Warn);
    assert!(
        check.detail.contains(
            "card0 NVIDIA GeForce RTX 3070: PCIe x8 (max x8), CPU-visible VRAM BAR unknown"
        )
    );
    assert!(check.detail.contains(
        "card1 AMD Radeon RX 6800: PCIe unknown (max unknown), CPU-visible VRAM BAR 256 MiB"
    ));
    assert!(check.detail.contains("Guest selection unverified"));
    assert!(hw.vendor_id.is_none() && hw.vram_bytes.is_none());
    assert_eq!(hw.arch, "unknown");
}
