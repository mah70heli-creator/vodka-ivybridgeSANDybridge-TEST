//! Compatibility detection and static binary translation for pre-Haswell
//! Intel CPUs (such as Ivy Bridge / Core i5-3570K) that lack `LZCNT`, `BMI1`,
//! `BMI2`, `AVX2`, or `FMA`.

use crate::ivy_bridge_rewriter::{CpuSupport, rewrite_image};
use anyhow::Result;
use larp_loader::LoadedImage;
use std::sync::OnceLock;

#[cfg(test)]
use iced_x86::{CpuidFeature, Decoder, DecoderOptions, Mnemonic};

#[cfg(test)]
const SCN_MEM_EXECUTE: u32 = 0x2000_0000;

fn detect_cpu_features() -> CpuSupport {
    #[cfg(target_arch = "x86_64")]
    {
        let max_basic = std::arch::x86_64::__cpuid(0).eax;
        let leaf1 = std::arch::x86_64::__cpuid(1);
        let leaf7 = if max_basic >= 7 {
            std::arch::x86_64::__cpuid_count(7, 0)
        } else {
            std::arch::x86_64::CpuidResult { eax: 0, ebx: 0, ecx: 0, edx: 0 }
        };
        let max_ext = std::arch::x86_64::__cpuid(0x8000_0000).eax;
        let ext1 = if max_ext >= 0x8000_0001 {
            std::arch::x86_64::__cpuid(0x8000_0001)
        } else {
            std::arch::x86_64::CpuidResult { eax: 0, ebx: 0, ecx: 0, edx: 0 }
        };
        let ext8 = if max_ext >= 0x8000_0008 {
            std::arch::x86_64::__cpuid(0x8000_0008)
        } else {
            std::arch::x86_64::CpuidResult { eax: 0, ebx: 0, ecx: 0, edx: 0 }
        };
        CpuSupport {
            lzcnt: (ext1.ecx & (1 << 5)) != 0,
            avx2: (leaf7.ebx & (1 << 5)) != 0,
            bmi1: (leaf7.ebx & (1 << 3)) != 0,
            bmi2: (leaf7.ebx & (1 << 8)) != 0,
            fma: (leaf1.ecx & (1 << 12)) != 0,
            movbe: (leaf1.ecx & (1 << 22)) != 0,
            f16c: (leaf1.ecx & (1 << 29)) != 0,
            clwb: (leaf7.ebx & (1 << 24)) != 0,
            clzero: (ext8.ebx & 1) != 0,
            monitorx: (ext1.ecx & (1 << 29)) != 0,
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        CpuSupport {
            lzcnt: true,
            avx2: true,
            bmi1: true,
            bmi2: true,
            fma: true,
            movbe: true,
            f16c: true,
            clwb: true,
            clzero: true,
            monitorx: true,
        }
    }
}

pub fn host_support() -> CpuSupport {
    static HOST: OnceLock<CpuSupport> = OnceLock::new();
    *HOST.get_or_init(|| {
        let cpu = detect_cpu_features();
        tracing::info!(
            lzcnt = cpu.lzcnt,
            avx2 = cpu.avx2,
            bmi1 = cpu.bmi1,
            bmi2 = cpu.bmi2,
            fma = cpu.fma,
            movbe = cpu.movbe,
            f16c = cpu.f16c,
            clwb = cpu.clwb,
            clzero = cpu.clzero,
            monitorx = cpu.monitorx,
            "host CPU instruction support"
        );
        cpu
    })
}

/// Translates unsupported CPU instructions (`LZCNT`, `AVX2`, `BMI1`, `BMI2`,
/// `FMA`, `F16C`) in `image` to pre-Haswell compatible instructions if the host lacks
/// any of them.
///
/// # Safety
/// `image` is mapped and no title thread inside `image` is running yet.
pub unsafe fn install_image(name: &str, image: &LoadedImage) -> Result<()> {
    let cpu = host_support();
    if cpu.all_supported() {
        return Ok(());
    }
    // SAFETY: caller guarantees mapped image before any thread runs inside it.
    let stats = unsafe { rewrite_image(name, image, &cpu)? };
    println!(
        "ivy-bridge     {name}: {} translated ({} in-place, {} trampolines, {} short-islands, {} traps, {} KiB slab in {} ms)",
        stats.total_unsup,
        stats.in_place,
        stats.trampolines,
        stats.short_islands,
        stats.ud2_traps,
        stats.slab_bytes_used >> 10,
        stats.elapsed_ms
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, HashSet};

    #[test]
    #[ignore]
    fn audit_title_images() {
        let dir = std::env::var("LARP_IMAGES_DIR").expect("set LARP_IMAGES_DIR to the larp cache\\images folder");
        let files = [
            "larp-image-b99f876b74d4a77f.dll",
            "larp-image-2d3fbea0ca5034e7.dll",
            "larp-image-f2a1938cf34f2ba6.dll",
            "larp-image-45d7eba75627fecc.dll",
            "larp-image-cb71456919aada87.dll",
        ];
        for name in files {
            let path = std::path::Path::new(&dir).join(name);
            let data = std::fs::read(&path).expect("read image");
            let info = larp_pe::ImageInfo::parse(&data).expect("parse pe");
            let mut branch_targets: HashSet<u64> = HashSet::new();
            let mut insns: Vec<(u64, u8, Mnemonic, bool)> = Vec::new();
            let mut by_mnemonic: BTreeMap<String, usize> = BTreeMap::new();
            let mut total_unsupported = 0usize;
            let mut len_lt5 = 0usize;
            let mut len_ge5 = 0usize;

            for sec in &info.sections {
                if sec.characteristics & SCN_MEM_EXECUTE == 0 || sec.file_size == 0 {
                    continue;
                }
                let start = sec.file_offset as usize;
                let end = start + (sec.file_size.min(sec.virtual_size) as usize);
                if end > data.len() {
                    continue;
                }
                let bytes = &data[start..end];
                let mut decoder = Decoder::with_ip(64, bytes, sec.rva as u64, DecoderOptions::NONE);
                while decoder.can_decode() {
                    let ins = decoder.decode();
                    if ins.is_invalid() {
                        continue;
                    }
                    let target = ins.near_branch_target();
                    if target != 0 {
                        branch_targets.insert(target);
                    }
                    let unsup = ins.mnemonic() == Mnemonic::Lzcnt
                        || ins.mnemonic() == Mnemonic::Tzcnt
                        || ins.cpuid_features().iter().any(|f| {
                            matches!(
                                f,
                                CpuidFeature::AVX2
                                    | CpuidFeature::F16C
                                    | CpuidFeature::BMI1
                                    | CpuidFeature::BMI2
                                    | CpuidFeature::FMA
                                    | CpuidFeature::LZCNT
                            )
                        });
                    if unsup {
                        total_unsupported += 1;
                        if ins.len() < 5 {
                            len_lt5 += 1;
                        } else {
                            len_ge5 += 1;
                        }
                        *by_mnemonic.entry(format!("{:?}", ins.mnemonic())).or_default() += 1;
                    }
                    insns.push((ins.ip(), ins.len() as u8, ins.mnemonic(), unsup));
                }
            }

            let mut cannot_fuse = 0usize;
            let mut cannot_fuse_by_m: BTreeMap<String, usize> = BTreeMap::new();
            for i in 0..insns.len() {
                let (ip, len, m, unsup) = insns[i];
                if !unsup || len >= 5 {
                    continue;
                }
                // Check if we can fuse with next instruction (not a branch target and same contiguous stream).
                let can_fuse = insns.get(i + 1).is_some_and(|&(next_ip, next_len, _, _)| {
                    next_ip == ip + len as u64
                        && !branch_targets.contains(&next_ip)
                        && (len + next_len) >= 5
                });
                if !can_fuse {
                    cannot_fuse += 1;
                    *cannot_fuse_by_m.entry(format!("{m:?}")).or_default() += 1;
                }
            }

            println!("=== {name} ===");
            println!(
                "total_unsup={total_unsupported} len>=5={len_ge5} len<5={len_lt5} cannot_fuse_to_5={cannot_fuse} unique_mnemonics={}",
                by_mnemonic.len()
            );
            if !cannot_fuse_by_m.is_empty() {
                println!("  cannot_fuse breakdown: {cannot_fuse_by_m:?}");
            }
            let mut top: Vec<_> = by_mnemonic.into_iter().collect();
            top.sort_by(|a, b| b.1.cmp(&a.1));
            for (m, c) in top {
                println!("  {m:20} {c}");
            }
        }
    }
}
