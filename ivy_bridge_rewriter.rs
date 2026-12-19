//! Static binary translator for Ivy Bridge and Sandy Bridge Intel CPUs.
//! AVX2, FMA3, BMI1, BMI2, LZCNT, and TZCNT are lowered to older instructions;
//! F16C conversions are statically lowered to ordinary integer/SSE/AVX1 code.

use anyhow::{Context, Result, bail};
use iced_x86::{
    Code, CpuidFeature, Decoder, DecoderOptions, Encoder, EncodingKind, FlowControl, Instruction,
    MemoryOperand, Mnemonic, OpKind, Register, RflagsBits,
};
use larp_loader::{CodeSlab, LoadedImage, patch_code, register_ud2_traps};
use larp_pe::ImageInfo;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};

// Declare before every helper that emits translated instructions.
macro_rules! emit {
    ($buf:expr, $rip:expr, $code:expr) => {
        encode_into($buf, $rip, &Instruction::with($code))?
    };
    ($buf:expr, $rip:expr, $code:expr, $a:expr) => {{
        let ins = Instruction::with1($code, $a)
            .map_err(|e| anyhow::anyhow!("with1 {:?}: {e:?}", $code))?;
        encode_into($buf, $rip, &ins)?
    }};
    ($buf:expr, $rip:expr, $code:expr, $a:expr, $b:expr) => {{
        let ins = Instruction::with2($code, $a, $b)
            .map_err(|e| anyhow::anyhow!("with2 {:?}: {e:?}", $code))?;
        encode_into($buf, $rip, &ins)?
    }};
    ($buf:expr, $rip:expr, $code:expr, $a:expr, $b:expr, $c:expr) => {{
        let ins = Instruction::with3($code, $a, $b, $c)
            .map_err(|e| anyhow::anyhow!("with3 {:?}: {e:?}", $code))?;
        encode_into($buf, $rip, &ins)?
    }};
    ($buf:expr, $rip:expr, $code:expr, $a:expr, $b:expr, $c:expr, $d:expr) => {{
        let ins = Instruction::with4($code, $a, $b, $c, $d)
            .map_err(|e| anyhow::anyhow!("with4 {:?}: {e:?}", $code))?;
        encode_into($buf, $rip, &ins)?
    }};
}


const SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const SLAB_CAP: usize = 16 * 1024 * 1024;
const MAX_TRAMPOLINE_RESERVE: usize = 4096;

#[derive(Clone, Copy, Debug)]
pub struct CpuSupport {
    pub lzcnt: bool,
    pub avx2: bool,
    pub bmi1: bool,
    pub bmi2: bool,
    pub fma: bool,
    pub movbe: bool,
    pub f16c: bool,
    pub clwb: bool,
    pub clzero: bool,
    pub monitorx: bool,
}

impl CpuSupport {
    pub fn all_supported(&self) -> bool {
        self.lzcnt
            && self.avx2
            && self.bmi1
            && self.bmi2
            && self.fma
            && self.movbe
            && self.f16c
            && self.clwb
            && self.clzero
            && self.monitorx
    }
}

#[derive(Default, Debug)]
pub struct RewriteStats {
    pub total_unsup: usize,
    pub in_place: usize,
    pub trampolines: usize,
    pub fused_forward: usize,
    pub fused_backward: usize,
    pub short_islands: usize,
    pub ud2_traps: usize,
    pub slab_bytes_used: usize,
    pub slabs_allocated: usize,
    pub elapsed_ms: u128,
}

pub fn is_unsupported(ins: &Instruction, cpu: &CpuSupport) -> bool {
    if !cpu.lzcnt && ins.mnemonic() == Mnemonic::Lzcnt {
        return true;
    }
    if !cpu.bmi1 && ins.mnemonic() == Mnemonic::Tzcnt {
        return true;
    }
    if !cpu.clwb && ins.mnemonic() == Mnemonic::Clwb {
        return true;
    }
    if !cpu.clzero && ins.mnemonic() == Mnemonic::Clzero {
        return true;
    }
    if !cpu.monitorx && matches!(ins.mnemonic(), Mnemonic::Monitorx | Mnemonic::Mwaitx) {
        return true;
    }
    ins.cpuid_features().iter().any(|&f| match f {
        CpuidFeature::AVX2 => !cpu.avx2,
        CpuidFeature::BMI1 => !cpu.bmi1,
        CpuidFeature::BMI2 => !cpu.bmi2,
        CpuidFeature::FMA => !cpu.fma,
        CpuidFeature::LZCNT => !cpu.lzcnt,
        CpuidFeature::MOVBE => !cpu.movbe,
        CpuidFeature::F16C => !cpu.f16c,
        _ => false,
    })
}

/// Scans `image` and rewrites every unsupported instruction to Ivy Bridge
/// compatible AVX1 / SSE / GPR machine code (in-place 1:1 swaps where exact,
/// `jmp rel32` trampolines in near `CodeSlab`s, and `ud2` VEH fallback for any
/// rare non-fusible 4-byte instruction).
///
/// # Safety
/// `image` must be mapped and no thread inside `image` (or its DLLs) may be
/// running yet.
pub unsafe fn rewrite_image(name: &str, image: &LoadedImage, cpu: &CpuSupport) -> Result<RewriteStats> {
    if cpu.all_supported() {
        return Ok(RewriteStats::default());
    }
    let base = image.base();
    let info = image.info();
    let image_span = info.size_of_image as usize;
    let branch_targets = unsafe { collect_pe_code_targets(base, info) };

    let mut exec_secs = Vec::new();
    for sec in &info.sections {
        if sec.characteristics & SCN_MEM_EXECUTE == 0 || sec.virtual_size == 0 {
            continue;
        }
        let len = sec.virtual_size.min(sec.file_size) as usize;
        if len > 0 {
            exec_secs.push((base + sec.rva as usize, len));
        }
    }
    // SAFETY: caller guarantees mapped title image and no running threads.
    unsafe { rewrite_sections(name, base, image_span, branch_targets, &exec_secs, cpu) }
}

/// Core planner + emitter operating over mapped executable memory regions
/// `(sec_va, sec_len)` within `[base, base + image_span)`.
///
/// # Safety
/// Every `(sec_va, sec_len)` must be readable committed memory belonging to the
/// process and not concurrently executed by other threads.
pub(crate) unsafe fn rewrite_sections(
    name: &str,
    base: usize,
    image_span: usize,
    mut branch_targets: HashSet<u64>,
    exec_secs: &[(usize, usize)],
    cpu: &CpuSupport,
) -> Result<RewriteStats> {
    if cpu.all_supported() {
        return Ok(RewriteStats::default());
    }
    let started = std::time::Instant::now();

    // 2. Decode executable sections & record direct near branch targets.
    struct DecodedSec {
        va: usize,
        len: usize,
        insns: Vec<Instruction>,
    }
    let mut decoded_secs = Vec::with_capacity(exec_secs.len());
    for &(va, len) in exec_secs {
        // SAFETY: mapped executable PE section within `image`.
        let bytes = unsafe { std::slice::from_raw_parts(va as *const u8, len) };
        let mut decoder = Decoder::with_ip(64, bytes, va as u64, DecoderOptions::NONE);
        let mut insns = Vec::with_capacity(len / 4);
        while decoder.can_decode() {
            let ins = decoder.decode();
            if !ins.is_invalid() {
                let target = ins.near_branch_target();
                if target != 0 {
                    branch_targets.insert(target);
                }
            }
            insns.push(ins);
        }
        decoded_secs.push(DecodedSec { va, len, insns });
    }

    // BMI instructions that must leave RFLAGS untouched (SHLX, RORX, ...) are lowered with
    // instructions that do change it. When the code that follows certainly overwrites the
    // arithmetic flags before anything reads them, the save/restore is skipped.
    let mut flags_dead: HashSet<u64> = HashSet::new();
    for sec in &decoded_secs {
        for (i, ins) in sec.insns.iter().enumerate() {
            if !ins.is_invalid()
                && is_flag_neutral_bmi(ins)
                && is_unsupported(ins, cpu)
                && arith_flags_dead_after(&sec.insns, i)
            {
                flags_dead.insert(ins.ip());
            }
        }
    }
    FLAGS_DEAD_AFTER.with(|set| *set.borrow_mut() = flags_dead);

    // 3. Plan rewrites per section.
    enum Patch {
        Bytes { va: u64, bytes: Vec<u8> },
    }
    enum PlanItem {
        InPlace { va: u64, bytes: Vec<u8> },
        Trampoline {
            patch_va: u64,
            patch_len: usize,
            return_va: u64,
            insns: Vec<Instruction>,
        },
        ShortIsland {
            patch_va: u64,
            patch_len: usize,
            cave_va: u64,
            return_va: u64,
            ins: Instruction,
        },
        Ud2Trap { ins: Instruction },
    }

    let mut stats = RewriteStats::default();
    let mut all_plans: Vec<(usize, usize, Vec<PlanItem>)> = Vec::with_capacity(decoded_secs.len());
    let mut unhandled_mnemonics: BTreeMap<String, usize> = BTreeMap::new();

    for sec in &decoded_secs {
        let mut items = Vec::new();
        let insns = &sec.insns;
        // SAFETY: mapped executable section bytes within `image`.
        let sec_bytes = unsafe { std::slice::from_raw_parts(sec.va as *const u8, sec.len) };
        let mut claimed_caves: HashSet<u64> = HashSet::new();
        // Track whether instruction `i` was already consumed (by in-place edit or forward fusion).
        let mut consumed = vec![false; insns.len()];

        let mut i = 0usize;
        while i < insns.len() {
            let ins = &insns[i];
            if ins.is_invalid() || !is_unsupported(ins, cpu) {
                i += 1;
                continue;
            }
            stats.total_unsup += 1;

            // `clwb` / `monitorx` / `mwaitx` are pure hints on PC: NOP / PAUSE in-place
            // (eliminates hundreds of thousands of spin-wait VEH exceptions per minute).
            if matches!(
                ins.mnemonic(),
                Mnemonic::Clwb | Mnemonic::Monitorx | Mnemonic::Mwaitx
            ) {
                consumed[i] = true;
                stats.in_place += 1;
                let mut bytes = vec![0x90u8; ins.len()];
                if ins.mnemonic() == Mnemonic::Mwaitx && bytes.len() >= 2 {
                    bytes[0] = 0xF3; // `pause` (`F3 90`) + trailing `nop`s
                }
                items.push(PlanItem::InPlace {
                    va: ins.ip(),
                    bytes,
                });
                i += 1;
                continue;
            }

            // Check if 1:1 AVX1 in-place substitution exists and fits in `ins.len()`.
            if let Some(in_place) = try_in_place_avx1(ins) {
                if let Some(bytes) = encode_fits(&in_place, ins.ip(), ins.len()) {
                    consumed[i] = true;
                    stats.in_place += 1;
                    items.push(PlanItem::InPlace {
                        va: ins.ip(),
                        bytes,
                    });
                    i += 1;
                    continue;
                }
            }

            // Can we emit a standalone 5-byte `jmp rel32` right at `ins.ip()`?
            // Coalesce consecutive unsupported instructions in the same straight-line
            // basic block (bridging up to 3 ordinary non-branching instructions between
            // them) to slash taken branches, BTB pressure, and I-cache hops on Ivy Bridge.
            if ins.len() >= 5 && can_translate(ins) {
                consumed[i] = true;
                let mut chain = vec![*ins];
                let end_idx = coalesce_trampoline_tail(
                    insns,
                    i,
                    &mut consumed,
                    &branch_targets,
                    cpu,
                    &mut chain,
                    &mut stats.total_unsup,
                );
                stats.trampolines += 1;
                items.push(PlanItem::Trampoline {
                    patch_va: ins.ip(),
                    patch_len: (insns[end_idx].next_ip() - ins.ip()) as usize,
                    return_va: insns[end_idx].next_ip(),
                    insns: chain,
                });
                i = end_idx + 1;
                continue;
            }

            // Short (< 5 byte) instruction: try forward fusion with insns[i + 1].
            if can_translate(ins)
                && let Some(next_ins) = insns.get(i + 1)
                && !consumed[i + 1]
                && !next_ins.is_invalid()
                && next_ins.ip() == ins.next_ip()
                && !branch_targets.contains(&next_ins.ip())
                && can_fuse_neighbor(next_ins, cpu)
                && ins.len() + next_ins.len() >= 5
            {
                let mut pair = vec![*ins];
                // Wait: if `next_ins` is itself unsupported, handle 1:1 swap if possible,
                // or translate it directly in the same trampoline!
                if is_unsupported(next_ins, cpu) {
                    stats.total_unsup += 1;
                    if let Some(rep) = try_in_place_avx1(next_ins) {
                        pair.push(rep);
                    } else {
                        pair.push(*next_ins);
                    }
                } else {
                    pair.push(*next_ins);
                }
                consumed[i] = true;
                consumed[i + 1] = true;
                let end_idx = if next_ins.flow_control() == FlowControl::Next {
                    coalesce_trampoline_tail(
                        insns,
                        i + 1,
                        &mut consumed,
                        &branch_targets,
                        cpu,
                        &mut pair,
                        &mut stats.total_unsup,
                    )
                } else {
                    i + 1
                };
                stats.trampolines += 1;
                stats.fused_forward += 1;
                items.push(PlanItem::Trampoline {
                    patch_va: ins.ip(),
                    patch_len: (insns[end_idx].next_ip() - ins.ip()) as usize,
                    return_va: insns[end_idx].next_ip(),
                    insns: pair,
                });
                i = end_idx + 1;
                continue;
            }

            // Try backward fusion with `insns[i - 1]`.
            if can_translate(ins) && i > 0 && !branch_targets.contains(&ins.ip()) {
                let prev_ins = &insns[i - 1];
                if !consumed[i - 1]
                    && !prev_ins.is_invalid()
                    && prev_ins.next_ip() == ins.ip()
                    && can_fuse_backward_neighbor(prev_ins, cpu)
                    && prev_ins.len() + ins.len() >= 5
                {
                    consumed[i - 1] = true;
                    consumed[i] = true;
                    stats.trampolines += 1;
                    stats.fused_backward += 1;
                    items.push(PlanItem::Trampoline {
                        patch_va: prev_ins.ip(),
                        patch_len: prev_ins.len() + ins.len(),
                        return_va: ins.next_ip(),
                        insns: vec![*prev_ins, *ins],
                    });
                    i += 1;
                    continue;
                }

                // Extend the immediately preceding straight-line trampoline to include `ins`.
                // Safe because `!branch_targets.contains(&ins.ip())` and the trampoline's
                // fallthrough returns directly to `ins.ip()`.
                if let Some(PlanItem::Trampoline {
                    patch_len,
                    return_va,
                    insns: prev_insns,
                    ..
                }) = items.last_mut()
                    && *return_va == ins.ip()
                    && prev_insns
                        .last()
                        .is_some_and(|last| last.flow_control() == FlowControl::Next)
                {
                    consumed[i] = true;
                    *patch_len += ins.len();
                    *return_va = ins.next_ip();
                    prev_insns.push(*ins);
                    stats.fused_backward += 1;
                    i += 1;
                    continue;
                }

                // Absorb an immediately preceding `PlanItem::InPlace` (e.g. 4-byte `vpor` -> `vorps`)
                // into a backward-fused trampoline so short instructions like 4-byte `vpcmpeqd`
                // before a branch merge point don't fall back to `ud2_trap`.
                if consumed[i - 1]
                    && !prev_ins.is_invalid()
                    && prev_ins.next_ip() == ins.ip()
                    && prev_ins.len() + ins.len() >= 5
                    && matches!(items.last(), Some(PlanItem::InPlace { va, .. }) if *va == prev_ins.ip())
                {
                    let absorbed = if let Some(rep) = try_in_place_avx1(prev_ins) {
                        Some(vec![rep, *ins])
                    } else if matches!(prev_ins.mnemonic(), Mnemonic::Clwb | Mnemonic::Monitorx) {
                        Some(vec![*ins])
                    } else if prev_ins.mnemonic() == Mnemonic::Mwaitx {
                        Some(vec![Instruction::with(Code::Pause), *ins])
                    } else {
                        None
                    };
                    if let Some(fused_insns) = absorbed {
                        items.pop();
                        stats.in_place -= 1;
                        consumed[i] = true;
                        stats.trampolines += 1;
                        stats.fused_backward += 1;
                        items.push(PlanItem::Trampoline {
                            patch_va: prev_ins.ip(),
                            patch_len: prev_ins.len() + ins.len(),
                            return_va: ins.next_ip(),
                            insns: fused_insns,
                        });
                        i += 1;
                        continue;
                    }
                }
            }

            // Short-jump island: 2-byte `jmp rel8` to a 5-byte `0xCC` inter-function
            // alignment cave within ±127 bytes, which then `jmp rel32`s to `CodeSlab`.
            if can_translate(ins)
                && ins.len() >= 2
                && let Some(cave_va) = find_cc_cave(
                    sec.va as u64,
                    sec_bytes,
                    ins.ip(),
                    &branch_targets,
                    &mut claimed_caves,
                )
            {
                consumed[i] = true;
                stats.trampolines += 1;
                stats.short_islands += 1;
                items.push(PlanItem::ShortIsland {
                    patch_va: ins.ip(),
                    patch_len: ins.len(),
                    cave_va,
                    return_va: ins.next_ip(),
                    ins: *ins,
                });
                i += 1;
                continue;
            }

            // F16C is never allowed to fall back to runtime #UD handling.
            // Its conversions must be lowered into Sandy Bridge instructions
            // before the image can start; fail the load if that was not possible.
            if is_f16c(ins) {
                bail!(
                    "ivy_bridge: F16C at {:#x} could not be statically lowered; refusing a runtime trap",
                    ins.ip()
                );
            }

            // Fallback: 2-byte `ud2` + `nop`s handled by VEH (`ud2_traps`).
            if !can_translate(ins) {
                *unhandled_mnemonics
                    .entry(format!("{:?}", ins.mnemonic()))
                    .or_default() += 1;
            }
            if ins.len() >= 2 {
                consumed[i] = true;
                stats.ud2_traps += 1;
                items.push(PlanItem::Ud2Trap { ins: *ins });
            } else {
                bail!(
                    "ivy_bridge: instruction shorter than 2 bytes at {:#x}: {:?}",
                    ins.ip(),
                    ins.mnemonic()
                );
            }
            i += 1;
        }

        all_plans.push((sec.va, sec.len, items));
    }

    if !unhandled_mnemonics.is_empty() {
        tracing::warn!(
            image = name,
            ?unhandled_mnemonics,
            "ivy_bridge: unhandled mnemonics fell back to ud2 traps"
        );
    }

    // 4. Allocate CodeSlabs & emit trampolines, collect final code patches & ud2 entries.
    let mut slabs = SlabPool::new(base, image_span)?;
    let mut trap_entries: Vec<Instruction> = Vec::new();
    let mut all_sec_patches: Vec<(usize, usize, Vec<Patch>)> = Vec::with_capacity(all_plans.len());

    for (sec_va, sec_len, items) in all_plans {
        let mut patches = Vec::with_capacity(items.len());
        for item in items {
            match item {
                PlanItem::InPlace { va, bytes } => patches.push(Patch::Bytes { va, bytes }),
                PlanItem::ShortIsland {
                    patch_va,
                    patch_len,
                    cave_va,
                    return_va,
                    ins,
                } => {
                    let tramp_va = slabs.emit_trampoline(|buf, start_rip| {
                        let mut cur_rip = start_rip;
                        emit_translated_ins(buf, &mut cur_rip, &ins)?;
                        emit_jmp_abs(buf, &mut cur_rip, return_va)
                    })?;

                    let rel8 = i8::try_from(cave_va as i64 - (patch_va + 2) as i64).with_context(
                        || format!("short island out of rel8 range: patch={patch_va:#x} cave={cave_va:#x}"),
                    )?;
                    let mut short_bytes = vec![0x90u8; patch_len];
                    short_bytes[0] = 0xEB;
                    short_bytes[1] = rel8 as u8;
                    patches.push(Patch::Bytes {
                        va: patch_va,
                        bytes: short_bytes,
                    });

                    let rel32 = i32::try_from(tramp_va as i64 - (cave_va + 5) as i64).with_context(
                        || format!("short island cave out of rel32 range: cave={cave_va:#x} tramp={tramp_va:#x}"),
                    )?;
                    let mut cave_bytes = [0u8; 5];
                    cave_bytes[0] = 0xE9;
                    cave_bytes[1..5].copy_from_slice(&rel32.to_le_bytes());
                    patches.push(Patch::Bytes {
                        va: cave_va,
                        bytes: cave_bytes.to_vec(),
                    });
                }
                PlanItem::Ud2Trap { ins } => {
                    trap_entries.push(ins);
                    let mut bytes = vec![0x90u8; ins.len()];
                    bytes[0] = 0x0F;
                    bytes[1] = 0x0B;
                    patches.push(Patch::Bytes {
                        va: ins.ip(),
                        bytes,
                    });
                }
                PlanItem::Trampoline {
                    patch_va,
                    patch_len,
                    return_va,
                    insns,
                } => {
                    let tramp_va = slabs.emit_trampoline(|buf, start_rip| {
                        let mut cur_rip = start_rip;
                        let mut ends_control_flow = false;
                        for (idx, step) in insns.iter().enumerate() {
                            if let Some(in_place) = is_unsupported(step, cpu)
                                .then(|| try_in_place_avx1(step))
                                .flatten()
                            {
                                emit_relocated_ins(buf, &mut cur_rip, &in_place, 0)?;
                            } else if is_unsupported(step, cpu) {
                                emit_translated_ins(buf, &mut cur_rip, step)?;
                            } else {
                                let widened = widen_branch_for_trampoline(step)?;
                                emit_relocated_ins(buf, &mut cur_rip, &widened, 0)?;
                                if idx + 1 == insns.len()
                                    && matches!(
                                        widened.flow_control(),
                                        FlowControl::Return | FlowControl::UnconditionalBranch
                                    )
                                {
                                    ends_control_flow = true;
                                }
                            }
                        }
                        if ends_control_flow {
                            Ok(())
                        } else {
                            emit_jmp_abs(buf, &mut cur_rip, return_va)
                        }
                    })?;

                    let after_jmp = patch_va + 5;
                    let rel = tramp_va as i64 - after_jmp as i64;
                    let rel32 = i32::try_from(rel).with_context(|| {
                        format!(
                            "trampoline out of rel32 range: patch={patch_va:#x} tramp={tramp_va:#x}"
                        )
                    })?;
                    let mut bytes = vec![0x90u8; patch_len];
                    bytes[0] = 0xE9;
                    bytes[1..5].copy_from_slice(&rel32.to_le_bytes());
                    patches.push(Patch::Bytes {
                        va: patch_va,
                        bytes,
                    });
                }
            }
        }
        all_sec_patches.push((sec_va, sec_len, patches));
    }

    let (slabs_used, slab_bytes_used) = slabs.seal_all()?;
    stats.slabs_allocated = slabs_used;
    stats.slab_bytes_used = slab_bytes_used;

    if !trap_entries.is_empty() {
        register_ud2_traps(trap_entries);
    }

    // 5. Patch all executable sections cleanly in one VirtualProtect pass per section.
    for (sec_va, sec_len, patches) in all_sec_patches {
        if patches.is_empty() {
            continue;
        }
        // SAFETY: `sec_va..sec_va+sec_len` is mapped title code and no title thread runs yet.
        unsafe {
            patch_code(sec_va, sec_len, |sec_bytes| {
                for Patch::Bytes { va, bytes } in patches {
                    let off = (va as usize) - sec_va;
                    sec_bytes[off..off + bytes.len()].copy_from_slice(&bytes);
                }
                Ok(())
            })?;
        }
    }

    stats.elapsed_ms = started.elapsed().as_millis();
    tracing::info!(
        image = name,
        total = stats.total_unsup,
        in_place = stats.in_place,
        trampolines = stats.trampolines,
        fused_fwd = stats.fused_forward,
        fused_bwd = stats.fused_backward,
        ud2_traps = stats.ud2_traps,
        slab_kib = stats.slab_bytes_used >> 10,
        slabs = stats.slabs_allocated,
        ms = stats.elapsed_ms,
        "ivy_bridge: binary translation complete"
    );
    Ok(stats)
}

unsafe fn collect_pe_code_targets(base: usize, info: &ImageInfo) -> HashSet<u64> {
    let mut targets = HashSet::new();
    let code_ranges: Vec<(u64, u64)> = info
        .sections
        .iter()
        .filter(|s| s.characteristics & SCN_MEM_EXECUTE != 0 && s.virtual_size > 0)
        .map(|s| {
            let start = base as u64 + u64::from(s.rva);
            (start, start + u64::from(s.virtual_size))
        })
        .collect();
    let in_code = |va: u64| code_ranges.iter().any(|&(s, e)| va >= s && va < e);

    // SAFETY: mapped PE headers inside `image`.
    unsafe {
        let u16_at = |off: usize| ((base + off) as *const u16).read_unaligned();
        let u32_at = |off: usize| ((base + off) as *const u32).read_unaligned();
        let u64_at = |off: usize| ((base + off) as *const u64).read_unaligned();
        if u16_at(0) != 0x5A4D {
            return targets;
        }
        let pe = u32_at(0x3C) as usize;
        if u32_at(pe) != 0x4550 || u16_at(pe + 24) != 0x20B {
            return targets;
        }
        let optional = pe + 24;
        let dir = |idx: usize| {
            (
                u32_at(optional + 112 + 8 * idx) as usize,
                u32_at(optional + 112 + 8 * idx + 4) as usize,
            )
        };

        // .pdata exception directory entries: both begin and end mark function boundaries.
        let (pdata_rva, pdata_size) = dir(3);
        if pdata_rva != 0 && pdata_size >= 12 {
            for i in 0..(pdata_size / 12) {
                let b = u32_at(pdata_rva + i * 12);
                let e = u32_at(pdata_rva + i * 12 + 4);
                if b < e {
                    targets.insert(base as u64 + u64::from(b));
                    targets.insert(base as u64 + u64::from(e));
                }
            }
        }

        // .reloc DIR64 entries pointing into code sections catch vtable entries and
        // 64-bit jump tables.
        let (reloc_rva, reloc_size) = dir(5);
        if reloc_rva != 0 && reloc_size >= 8 {
            let mut off = 0usize;
            while off + 8 <= reloc_size {
                let page_rva = u32_at(reloc_rva + off) as usize;
                let block_size = u32_at(reloc_rva + off + 4) as usize;
                if block_size < 8 || off + block_size > reloc_size {
                    break;
                }
                let entries = (block_size - 8) / 2;
                for j in 0..entries {
                    let entry = u16_at(reloc_rva + off + 8 + j * 2);
                    let typ = entry >> 12;
                    let delta = (entry & 0x0FFF) as usize;
                    if typ == 10 {
                        let ptr_va = u64_at(page_rva + delta);
                        if in_code(ptr_va) {
                            targets.insert(ptr_va);
                        }
                    }
                }
                off += block_size;
            }
        }
    }
    targets
}

struct SlabPool {
    base: usize,
    image_span: usize,
    slabs: Vec<(CodeSlab, usize)>,
}

impl SlabPool {
    fn new(base: usize, image_span: usize) -> Result<Self> {
        let first = CodeSlab::alloc_near(base, image_span, SLAB_CAP)?;
        Ok(Self {
            base,
            image_span,
            slabs: vec![(first, 0)],
        })
    }

    fn emit_trampoline(&mut self, build: impl FnOnce(&mut Vec<u8>, u64) -> Result<()>) -> Result<u64> {
        if let Some((last, used)) = self.slabs.last()
            && last.cap().saturating_sub(*used) < MAX_TRAMPOLINE_RESERVE
        {
            let next = CodeSlab::alloc_near(self.base, self.image_span, SLAB_CAP)?;
            self.slabs.push((next, 0));
        }
        let (slab, used) = self.slabs.last_mut().expect("non-empty slab pool");
        let start_rip = (slab.base_addr() + *used) as u64;
        let mut buf = Vec::with_capacity(96);
        build(&mut buf, start_rip)?;
        if *used + buf.len() > slab.cap() {
            bail!(
                "trampoline exceeded reserved slab window ({} bytes)",
                buf.len()
            );
        }
        slab.as_mut_slice()[*used..*used + buf.len()].copy_from_slice(&buf);
        *used += buf.len();
        Ok(start_rip)
    }

    fn seal_all(self) -> Result<(usize, usize)> {
        let count = self.slabs.len();
        let mut total_used = 0usize;
        for (slab, used) in self.slabs {
            total_used += used;
            slab.seal(used)?;
        }
        Ok((count, total_used))
    }
}

fn widen_jcc_rel32(code: Code) -> Option<Code> {
    Some(match code {
        Code::Jo_rel8_64 => Code::Jo_rel32_64,
        Code::Jno_rel8_64 => Code::Jno_rel32_64,
        Code::Jb_rel8_64 => Code::Jb_rel32_64,
        Code::Jae_rel8_64 => Code::Jae_rel32_64,
        Code::Je_rel8_64 => Code::Je_rel32_64,
        Code::Jne_rel8_64 => Code::Jne_rel32_64,
        Code::Jbe_rel8_64 => Code::Jbe_rel32_64,
        Code::Ja_rel8_64 => Code::Ja_rel32_64,
        Code::Js_rel8_64 => Code::Js_rel32_64,
        Code::Jns_rel8_64 => Code::Jns_rel32_64,
        Code::Jp_rel8_64 => Code::Jp_rel32_64,
        Code::Jnp_rel8_64 => Code::Jnp_rel32_64,
        Code::Jl_rel8_64 => Code::Jl_rel32_64,
        Code::Jge_rel8_64 => Code::Jge_rel32_64,
        Code::Jle_rel8_64 => Code::Jle_rel32_64,
        Code::Jg_rel8_64 => Code::Jg_rel32_64,
        _ => return None,
    })
}

fn widen_branch_for_trampoline(ins: &Instruction) -> Result<Instruction> {
    let wide = if ins.code() == Code::Jmp_rel8_64 {
        Some(Code::Jmp_rel32_64)
    } else {
        widen_jcc_rel32(ins.code())
    };
    if let Some(code) = wide {
        Instruction::with_branch(code, ins.near_branch_target())
            .map_err(|e| anyhow::anyhow!("widen_branch {code:?}: {e:?}"))
    } else {
        Ok(*ins)
    }
}

fn can_fuse_branch_or_call(ins: &Instruction) -> bool {
    match ins.flow_control() {
        FlowControl::Next => true,
        FlowControl::Return => matches!(ins.code(), Code::Retnq | Code::Retnq_imm16),
        FlowControl::UnconditionalBranch => {
            matches!(ins.code(), Code::Jmp_rel8_64 | Code::Jmp_rel32_64 | Code::Jmp_rm64)
        }
        FlowControl::ConditionalBranch => {
            widen_jcc_rel32(ins.code()).is_some()
                || matches!(
                    ins.code(),
                    Code::Jo_rel32_64
                        | Code::Jno_rel32_64
                        | Code::Jb_rel32_64
                        | Code::Jae_rel32_64
                        | Code::Je_rel32_64
                        | Code::Jne_rel32_64
                        | Code::Jbe_rel32_64
                        | Code::Ja_rel32_64
                        | Code::Js_rel32_64
                        | Code::Jns_rel32_64
                        | Code::Jp_rel32_64
                        | Code::Jnp_rel32_64
                        | Code::Jl_rel32_64
                        | Code::Jge_rel32_64
                        | Code::Jle_rel32_64
                        | Code::Jg_rel32_64
                )
        }
        _ => false,
    }
}

fn can_fuse_neighbor(ins: &Instruction, cpu: &CpuSupport) -> bool {
    if matches!(ins.mnemonic(), Mnemonic::Int3 | Mnemonic::Ud2) || ins.is_vsib() {
        return false;
    }
    if is_unsupported(ins, cpu) {
        ins.flow_control() == FlowControl::Next
            && (try_in_place_avx1(ins).is_some() || can_translate(ins))
    } else {
        can_fuse_branch_or_call(ins)
    }
}

fn can_bridge_regular(ins: &Instruction, cpu: &CpuSupport) -> bool {
    !ins.is_invalid()
        && ins.flow_control() == FlowControl::Next
        && !ins.is_vsib()
        && !is_unsupported(ins, cpu)
        && !matches!(
            ins.mnemonic(),
            Mnemonic::Int3
                | Mnemonic::Ud2
                | Mnemonic::Extrq
                | Mnemonic::Insertq
                | Mnemonic::Rdpid
                | Mnemonic::Rdpru
                | Mnemonic::Clwb
                | Mnemonic::Clzero
                | Mnemonic::Monitorx
                | Mnemonic::Mwaitx
                | Mnemonic::Cpuid
                | Mnemonic::Rdtsc
                | Mnemonic::Rdtscp
                | Mnemonic::Syscall
                | Mnemonic::Xgetbv
        )
}

/// Extends an already-open straight-line trampoline across subsequent
/// unsupported instructions in the same basic block, bridging up to
/// `MAX_BRIDGE` ordinary `FlowControl::Next` instructions between them.
/// Returns the last instruction index included in the chain.
fn coalesce_trampoline_tail(
    insns: &[Instruction],
    start_end_idx: usize,
    consumed: &mut [bool],
    branch_targets: &HashSet<u64>,
    cpu: &CpuSupport,
    chain: &mut Vec<Instruction>,
    total_unsup: &mut usize,
) -> usize {
    const MAX_BRIDGE: usize = 3;
    const MAX_CHAIN_INSNS: usize = 24;

    let mut end_idx = start_end_idx;
    let mut pending: Vec<(usize, Instruction, bool)> = Vec::with_capacity(MAX_BRIDGE);

    let mut j = end_idx + 1;
    while j < insns.len() && chain.len() + pending.len() < MAX_CHAIN_INSNS {
        let cand = &insns[j];
        if consumed[j]
            || cand.is_invalid()
            || cand.ip() != insns[j - 1].next_ip()
            || branch_targets.contains(&cand.ip())
            || cand.flow_control() != FlowControl::Next
            || cand.is_vsib()
        {
            break;
        }
        if is_unsupported(cand, cpu) {
            if matches!(
                cand.mnemonic(),
                Mnemonic::Clwb | Mnemonic::Monitorx | Mnemonic::Mwaitx
            ) {
                break;
            }
            if let Some(rep) = try_in_place_avx1(cand) {
                if pending.len() >= MAX_BRIDGE {
                    break;
                }
                pending.push((j, rep, true));
            } else if can_translate(cand) {
                for (pidx, pins, p_unsup) in pending.drain(..) {
                    consumed[pidx] = true;
                    if p_unsup {
                        *total_unsup += 1;
                    }
                    chain.push(pins);
                }
                consumed[j] = true;
                *total_unsup += 1;
                chain.push(*cand);
                end_idx = j;
            } else {
                break;
            }
        } else if can_bridge_regular(cand, cpu) {
            if pending.len() >= MAX_BRIDGE {
                break;
            }
            pending.push((j, *cand, false));
        } else {
            break;
        }
        j += 1;
    }

    end_idx
}

fn can_fuse_backward_neighbor(ins: &Instruction, cpu: &CpuSupport) -> bool {
    if ins.flow_control() != FlowControl::Next
        || matches!(ins.mnemonic(), Mnemonic::Int3 | Mnemonic::Ud2)
        || ins.is_vsib()
    {
        return false;
    }
    !is_unsupported(ins, cpu)
}

fn encode_fits(ins: &Instruction, ip: u64, max_len: usize) -> Option<Vec<u8>> {
    let mut enc = Encoder::new(64);
    let len = enc.encode(ins, ip).ok()?;
    if len > max_len {
        return None;
    }
    let mut out = enc.take_buffer();
    out.resize(max_len, 0x90);
    Some(out)
}

/// Maps AVX2 instructions that have an exact 1:1 AVX1 equivalent (same bit-for-bit
/// behavior and width) so they patch completely in-place with zero overhead.
fn try_in_place_avx1(ins: &Instruction) -> Option<Instruction> {
    let m = ins.mnemonic();

    // Kapemero's Sandy Bridge patch identifies two 128-bit broadcasts that
    // have exact AVX1 equivalents. Lower them before the general trampoline
    // planner so these hot instructions need neither a code cave nor a VEH
    // round-trip. The 32-bit broadcast is a zero-control VPSHUFD; the 64-bit
    // broadcast is VMOVDDUP. Both preserve the complete XMM result.
    if matches!(m, Mnemonic::Vbroadcastss | Mnemonic::Vpbroadcastd)
        && ins.op0_register().is_xmm()
        && ins.op1_kind() == OpKind::Register
    {
        return Instruction::with3(
            Code::VEX_Vpshufd_xmm_xmmm128_imm8,
            ins.op0_register(),
            ins.op1_register(),
            0u32,
        )
        .ok();
    }

    let code = match m {
        Mnemonic::Vpbroadcastq
            if ins.op0_register().is_xmm() && ins.op1_kind() == OpKind::Register =>
        {
            Code::VEX_Vmovddup_xmm_xmmm64
        }
        Mnemonic::Vextracti128 => Code::VEX_Vextractf128_xmmm128_ymm_imm8,
        Mnemonic::Vinserti128 => Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8,
        Mnemonic::Vperm2i128 => Code::VEX_Vperm2f128_ymm_ymm_ymmm256_imm8,
        Mnemonic::Vbroadcasti128 => Code::VEX_Vbroadcastf128_ymm_m128,
        Mnemonic::Vpmaskmovd => match (ins.op0_kind(), ins.op0_register().is_ymm()) {
            (OpKind::Memory, _) => {
                if ins.op2_register().is_ymm() {
                    Code::VEX_Vmaskmovps_m256_ymm_ymm
                } else {
                    Code::VEX_Vmaskmovps_m128_xmm_xmm
                }
            }
            (OpKind::Register, true) => Code::VEX_Vmaskmovps_ymm_ymm_m256,
            (OpKind::Register, false) => Code::VEX_Vmaskmovps_xmm_xmm_m128,
            _ => return None,
        },
        Mnemonic::Vpmaskmovq => match (ins.op0_kind(), ins.op0_register().is_ymm()) {
            (OpKind::Memory, _) => {
                if ins.op2_register().is_ymm() {
                    Code::VEX_Vmaskmovpd_m256_ymm_ymm
                } else {
                    Code::VEX_Vmaskmovpd_m128_xmm_xmm
                }
            }
            (OpKind::Register, true) => Code::VEX_Vmaskmovpd_ymm_ymm_m256,
            (OpKind::Register, false) => Code::VEX_Vmaskmovpd_xmm_xmm_m128,
            _ => return None,
        },
        Mnemonic::Vpblendd => {
            if ins.op0_register().is_ymm() {
                Code::VEX_Vblendps_ymm_ymm_ymmm256_imm8
            } else {
                Code::VEX_Vblendps_xmm_xmm_xmmm128_imm8
            }
        }
        Mnemonic::Vpxor if ins.op0_register().is_ymm() => Code::VEX_Vxorps_ymm_ymm_ymmm256,
        Mnemonic::Vpor if ins.op0_register().is_ymm() => Code::VEX_Vorps_ymm_ymm_ymmm256,
        Mnemonic::Vpand if ins.op0_register().is_ymm() => Code::VEX_Vandps_ymm_ymm_ymmm256,
        Mnemonic::Vpandn if ins.op0_register().is_ymm() => Code::VEX_Vandnps_ymm_ymm_ymmm256,
        _ => return None,
    };

    let mut out = *ins;
    out.set_code(code);
    Some(out)
}


/// F16C has no AVX1 opcode equivalent. Replace the conversions before the
/// title executes them, using ordinary integer instructions and AVX1 moves.
fn is_f16c(ins: &Instruction) -> bool {
    matches!(ins.mnemonic(), Mnemonic::Vcvtph2ps | Mnemonic::Vcvtps2ph)
}

const F16C_SAVED_GPRS: [Register; 7] = [
    Register::RAX, Register::RCX, Register::RDX, Register::R8,
    Register::R9, Register::R10, Register::R11,
];
const F16C_FRAME: i64 = 96;
const F16C_STACK_DISPLACEMENT: i64 = 160;
const F16C_SOURCE: i64 = 0;
const F16C_OUTPUT: i64 = 32;
const F16C_MXCSR: i64 = 64;
const F16C_ROUNDING: i64 = 68;

fn emit_f16c_prologue(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction) -> Result<()> {
    emit0(buf, cur_rip, Code::Pushfq)?;
    for reg in F16C_SAVED_GPRS {
        emit!(buf, cur_rip, Code::Push_r64, reg);
    }
    emit_lea_rsp(buf, cur_rip, -F16C_FRAME)?;

    let has_memory = (ins.mnemonic() == Mnemonic::Vcvtph2ps && ins.op1_kind() == OpKind::Memory)
        || (ins.mnemonic() == Mnemonic::Vcvtps2ph && ins.op0_kind() == OpKind::Memory);
    if has_memory {
        let address = mem_from_ins(ins, 0, F16C_STACK_DISPLACEMENT)?;
        emit!(buf, cur_rip, Code::Lea_r64_m, Register::R11, address);
    }
    Ok(())
}

fn emit_f16c_epilogue(buf: &mut Vec<u8>, cur_rip: &mut u64) -> Result<()> {
    emit_lea_rsp(buf, cur_rip, F16C_FRAME)?;
    for reg in F16C_SAVED_GPRS.iter().rev() {
        emit!(buf, cur_rip, Code::Pop_r64, *reg);
    }
    emit0(buf, cur_rip, Code::Popfq)?;
    Ok(())
}

fn emit_f16_to_f32_lane(
    buf: &mut Vec<u8>,
    cur_rip: &mut u64,
    source_offset: i64,
    output_offset: i64,
) -> Result<()> {
    let src = mem_base_disp(Register::RSP, source_offset);
    let out = mem_base_disp(Register::RSP, output_offset);
    emit!(buf, cur_rip, Code::Movzx_r32_rm16, Register::EAX, src);

    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EDX, Register::EAX);
    emit!(buf, cur_rip, Code::And_rm32_imm32, Register::EDX, 0x8000i32);
    emit!(buf, cur_rip, Code::Shl_rm32_imm8, Register::EDX, 16u32);

    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::ECX, Register::EAX);
    emit!(buf, cur_rip, Code::Shr_rm32_imm8, Register::ECX, 10u32);
    emit!(buf, cur_rip, Code::And_rm32_imm8, Register::ECX, 31u32);
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::R8D, Register::EAX);
    emit!(buf, cur_rip, Code::And_rm32_imm32, Register::R8D, 0x3ffi32);

    emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::ECX, 31u32);
    let j_special = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::ECX, Register::ECX);
    let j_subnormal = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;

    emit!(buf, cur_rip, Code::Add_rm32_imm8, Register::ECX, 112i32);
    emit!(buf, cur_rip, Code::Shl_rm32_imm8, Register::ECX, 23u32);
    emit!(buf, cur_rip, Code::Shl_rm32_imm8, Register::R8D, 13u32);
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EAX, Register::EDX);
    emit!(buf, cur_rip, Code::Or_rm32_r32, Register::EAX, Register::ECX);
    emit!(buf, cur_rip, Code::Or_rm32_r32, Register::EAX, Register::R8D);
    let j_normal_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_special)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::R8D, Register::R8D);
    let j_infinity = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Shl_rm32_imm8, Register::R8D, 13u32);
    emit!(buf, cur_rip, Code::Or_rm32_imm32, Register::R8D, 0x7fc0_0000i32);
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EAX, Register::R8D);
    emit!(buf, cur_rip, Code::Or_rm32_r32, Register::EAX, Register::EDX);
    let j_nan_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_infinity)?;
    emit!(buf, cur_rip, Code::Mov_r32_imm32, Register::EAX, 0x7f80_0000u32);
    emit!(buf, cur_rip, Code::Or_rm32_r32, Register::EAX, Register::EDX);
    let j_infinity_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_subnormal)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::R8D, Register::R8D);
    let j_zero = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Bsr_r32_rm32, Register::R9D, Register::R8D);
    emit!(buf, cur_rip, Code::Mov_r32_imm32, Register::ECX, 23u32);
    emit!(buf, cur_rip, Code::Sub_rm32_r32, Register::ECX, Register::R9D);
    emit!(buf, cur_rip, Code::Shl_rm32_CL, Register::R8D, Register::CL);
    emit!(buf, cur_rip, Code::And_rm32_imm32, Register::R8D, 0x007f_ffffi32);
    emit!(buf, cur_rip, Code::Add_rm32_imm8, Register::R9D, 103i32);
    emit!(buf, cur_rip, Code::Shl_rm32_imm8, Register::R9D, 23u32);
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EAX, Register::EDX);
    emit!(buf, cur_rip, Code::Or_rm32_r32, Register::EAX, Register::R9D);
    emit!(buf, cur_rip, Code::Or_rm32_r32, Register::EAX, Register::R8D);
    let j_subnormal_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_zero)?;
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EAX, Register::EDX);
    let zero_store = *cur_rip;
    patch_rel32_here(buf, zero_store, j_normal_done)?;
    patch_rel32_here(buf, zero_store, j_nan_done)?;
    patch_rel32_here(buf, zero_store, j_infinity_done)?;
    patch_rel32_here(buf, zero_store, j_subnormal_done)?;
    emit!(buf, cur_rip, Code::Mov_rm32_r32, out, Register::EAX);
    Ok(())
}

fn emit_f16c_rounding_mode(
    buf: &mut Vec<u8>,
    cur_rip: &mut u64,
    imm8: u8,
) -> Result<()> {
    let mxcsr = mem_base_disp(Register::RSP, F16C_MXCSR);
    let mode = mem_base_disp(Register::RSP, F16C_ROUNDING);
    if imm8 & 4 != 0 {
        emit!(buf, cur_rip, Code::Stmxcsr_m32, mxcsr);
        emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::R10D, mxcsr);
        emit!(buf, cur_rip, Code::Shr_rm32_imm8, Register::R10D, 13u32);
        emit!(buf, cur_rip, Code::And_rm32_imm8, Register::R10D, 3u32);
    } else {
        emit!(buf, cur_rip, Code::Mov_r32_imm32, Register::R10D, (imm8 & 3) as u32);
    }
    emit!(buf, cur_rip, Code::Mov_rm32_r32, mode, Register::R10D);
    Ok(())
}

fn emit_f32_to_f16_lane(
    buf: &mut Vec<u8>,
    cur_rip: &mut u64,
    source_offset: i64,
    output_offset: i64,
) -> Result<()> {
    let src = mem_base_disp(Register::RSP, source_offset);
    let out = mem_base_disp(Register::RSP, output_offset);
    let mode_mem = mem_base_disp(Register::RSP, F16C_ROUNDING);

    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EAX, src);
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EDX, Register::EAX);
    emit!(buf, cur_rip, Code::Shr_rm32_imm8, Register::EDX, 16u32);
    emit!(buf, cur_rip, Code::And_rm32_imm32, Register::EDX, 0x8000i32);
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::ECX, Register::EAX);
    emit!(buf, cur_rip, Code::Shr_rm32_imm8, Register::ECX, 23u32);
    emit!(buf, cur_rip, Code::And_rm32_imm32, Register::ECX, 0xffi32);
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::R8D, Register::EAX);
    emit!(buf, cur_rip, Code::And_rm32_imm32, Register::R8D, 0x007f_ffffi32);

    emit!(buf, cur_rip, Code::Cmp_rm32_imm32, Register::ECX, 255i32);
    let j_special = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::ECX, Register::ECX);
    let j_exp_zero = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;

    emit!(buf, cur_rip, Code::Sub_rm32_imm8, Register::ECX, 112i32);
    emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::ECX, 31i32);
    let j_overflow = emit_jcc_placeholder(buf, cur_rip, Code::Jge_rel32_64)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::ECX, Register::ECX);
    let j_subnormal = emit_jcc_placeholder(buf, cur_rip, Code::Jle_rel32_64)?;

    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EAX, Register::ECX);
    emit!(buf, cur_rip, Code::Shl_rm32_imm8, Register::EAX, 10u32);
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::R9D, Register::R8D);
    emit!(buf, cur_rip, Code::Shr_rm32_imm8, Register::R9D, 13u32);
    emit!(buf, cur_rip, Code::Or_rm32_r32, Register::EAX, Register::R9D);
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::R9D, Register::R8D);
    emit!(buf, cur_rip, Code::And_rm32_imm32, Register::R9D, 0x1fffi32);
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::R9D, Register::R9D);
    let j_normal_finish = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::R10D, mode_mem);
    emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::R10D, 0i32);
    let j_normal_nearest = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::R10D, 1i32);
    let j_normal_down = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::R10D, 2i32);
    let j_normal_up = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    let j_normal_finish_2 = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_normal_nearest)?;
    emit!(buf, cur_rip, Code::Cmp_rm32_imm32, Register::R9D, 0x1000i32);
    let j_normal_bump_a = emit_jcc_placeholder(buf, cur_rip, Code::Ja_rel32_64)?;
    let j_normal_no_bump_a = emit_jcc_placeholder(buf, cur_rip, Code::Jb_rel32_64)?;
    emit!(buf, cur_rip, Code::Test_rm32_imm32, Register::EAX, 1i32);
    let j_normal_bump_b = emit_jcc_placeholder(buf, cur_rip, Code::Jne_rel32_64)?;
    let j_normal_no_bump_b = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_normal_down)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::EDX, Register::EDX);
    let j_normal_down_no = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    let j_normal_down_bump = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_normal_up)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::EDX, Register::EDX);
    let j_normal_up_no = emit_jcc_placeholder(buf, cur_rip, Code::Jne_rel32_64)?;
    let j_normal_up_bump = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    let normal_bump_target = *cur_rip;
    for patch in [j_normal_bump_a, j_normal_bump_b, j_normal_down_bump, j_normal_up_bump] {
        patch_rel32_here(buf, normal_bump_target, patch)?;
    }
    emit!(buf, cur_rip, Code::Inc_rm32, Register::EAX);
    let normal_finish_target = *cur_rip;
    for patch in [
        j_normal_finish, j_normal_finish_2, j_normal_no_bump_a, j_normal_no_bump_b,
        j_normal_down_no, j_normal_up_no,
    ] {
        patch_rel32_here(buf, normal_finish_target, patch)?;
    }
    emit!(buf, cur_rip, Code::Or_rm32_r32, Register::EAX, Register::EDX);
    let j_normal_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_special)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::R8D, Register::R8D);
    let j_special_inf = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Shr_rm32_imm8, Register::R8D, 13u32);
    emit!(buf, cur_rip, Code::Or_rm32_imm32, Register::R8D, 0x7e00i32);
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EAX, Register::R8D);
    emit!(buf, cur_rip, Code::Or_rm32_r32, Register::EAX, Register::EDX);
    let j_nan_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;
    patch_rel32_here(buf, *cur_rip, j_special_inf)?;
    emit!(buf, cur_rip, Code::Mov_r32_imm32, Register::EAX, 0x7c00u32);
    emit!(buf, cur_rip, Code::Or_rm32_r32, Register::EAX, Register::EDX);
    let j_inf_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_exp_zero)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::R8D, Register::R8D);
    let j_float_zero = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    let j_float_tiny = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;
    patch_rel32_here(buf, *cur_rip, j_float_zero)?;
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EAX, Register::EDX);
    let j_zero_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_overflow)?;
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::R10D, mode_mem);
    emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::R10D, 0i32);
    let j_ov_nearest = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::R10D, 1i32);
    let j_ov_down = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::R10D, 2i32);
    let j_ov_up = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Mov_r32_imm32, Register::EAX, 0x7bffu32);
    let j_ov_max_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_ov_down)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::EDX, Register::EDX);
    let j_ov_down_inf = emit_jcc_placeholder(buf, cur_rip, Code::Jne_rel32_64)?;
    emit!(buf, cur_rip, Code::Mov_r32_imm32, Register::EAX, 0x7bffu32);
    let j_ov_down_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_ov_up)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::EDX, Register::EDX);
    let j_ov_up_max = emit_jcc_placeholder(buf, cur_rip, Code::Jne_rel32_64)?;
    let j_ov_up_inf = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_ov_nearest)?;
    let j_ov_nearest_inf = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    let ov_inf_target = *cur_rip;
    for patch in [j_ov_down_inf, j_ov_up_inf, j_ov_nearest_inf] {
        patch_rel32_here(buf, ov_inf_target, patch)?;
    }
    emit!(buf, cur_rip, Code::Mov_r32_imm32, Register::EAX, 0x7c00u32);
    let j_ov_inf_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    let ov_max_target = *cur_rip;
    for patch in [j_ov_max_done, j_ov_down_done, j_ov_up_max] {
        patch_rel32_here(buf, ov_max_target, patch)?;
    }
    emit!(buf, cur_rip, Code::Mov_r32_imm32, Register::EAX, 0x7bffu32);
    let j_ov_max_finish = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    let ov_finish_target = *cur_rip;
    for patch in [j_ov_inf_done, j_ov_max_finish] {
        patch_rel32_here(buf, ov_finish_target, patch)?;
    }
    emit!(buf, cur_rip, Code::Or_rm32_r32, Register::EAX, Register::EDX);
    let j_overflow_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_subnormal)?;
    emit!(buf, cur_rip, Code::Mov_r32_imm32, Register::R9D, 14u32);
    emit!(buf, cur_rip, Code::Sub_rm32_r32, Register::R9D, Register::ECX);
    emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::R9D, 25i32);
    let j_sub_tiny = emit_jcc_placeholder(buf, cur_rip, Code::Jae_rel32_64)?;
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EAX, Register::R8D);
    emit!(buf, cur_rip, Code::Or_rm32_imm32, Register::EAX, 0x0080_0000i32);
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::R8D, Register::EAX);
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::ECX, Register::R9D);
    emit!(buf, cur_rip, Code::Shr_rm32_CL, Register::EAX, Register::CL);
    emit!(buf, cur_rip, Code::Mov_r32_imm32, Register::R9D, 1u32);
    emit!(buf, cur_rip, Code::Shl_rm32_CL, Register::R9D, Register::CL);
    emit!(buf, cur_rip, Code::Dec_rm32, Register::R9D);
    emit!(buf, cur_rip, Code::And_rm32_r32, Register::R9D, Register::R8D);
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::R9D, Register::R9D);
    let j_sub_no_round = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Dec_rm32, Register::ECX);
    emit!(buf, cur_rip, Code::Mov_r32_imm32, Register::R10D, 1u32);
    emit!(buf, cur_rip, Code::Shl_rm32_CL, Register::R10D, Register::CL);
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::ECX, mode_mem);
    emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::ECX, 0i32);
    let j_sub_nearest = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::ECX, 1i32);
    let j_sub_down = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::ECX, 2i32);
    let j_sub_up = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    let j_sub_finish_no = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_sub_nearest)?;
    emit!(buf, cur_rip, Code::Cmp_r32_rm32, Register::R9D, Register::R10D);
    let j_sub_bump_a = emit_jcc_placeholder(buf, cur_rip, Code::Ja_rel32_64)?;
    let j_sub_no_a = emit_jcc_placeholder(buf, cur_rip, Code::Jb_rel32_64)?;
    emit!(buf, cur_rip, Code::Test_rm32_imm32, Register::EAX, 1i32);
    let j_sub_bump_b = emit_jcc_placeholder(buf, cur_rip, Code::Jne_rel32_64)?;
    let j_sub_no_b = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_sub_down)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::EDX, Register::EDX);
    let j_sub_down_no = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    let j_sub_down_bump = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_sub_up)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::EDX, Register::EDX);
    let j_sub_up_no = emit_jcc_placeholder(buf, cur_rip, Code::Jne_rel32_64)?;
    let j_sub_up_bump = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    let sub_bump_target = *cur_rip;
    for patch in [j_sub_bump_a, j_sub_bump_b, j_sub_down_bump, j_sub_up_bump] {
        patch_rel32_here(buf, sub_bump_target, patch)?;
    }
    emit!(buf, cur_rip, Code::Inc_rm32, Register::EAX);
    let sub_finish_target = *cur_rip;
    for patch in [
        j_sub_no_round, j_sub_finish_no, j_sub_no_a, j_sub_no_b,
        j_sub_down_no, j_sub_up_no,
    ] {
        patch_rel32_here(buf, sub_finish_target, patch)?;
    }
    emit!(buf, cur_rip, Code::Or_rm32_r32, Register::EAX, Register::EDX);
    let j_sub_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    let tiny_target = *cur_rip;
    for patch in [j_float_tiny, j_sub_tiny] {
        patch_rel32_here(buf, tiny_target, patch)?;
    }
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::ECX, mode_mem);
    emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::ECX, 1i32);
    let j_tiny_down = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::ECX, 2i32);
    let j_tiny_up = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EAX, Register::EDX);
    let j_tiny_done_a = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_tiny_down)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::EDX, Register::EDX);
    let j_tiny_down_zero = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EAX, Register::EDX);
    emit!(buf, cur_rip, Code::Or_rm32_imm8, Register::EAX, 1i32);
    let j_tiny_done_b = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    patch_rel32_here(buf, *cur_rip, j_tiny_up)?;
    emit!(buf, cur_rip, Code::Test_rm32_r32, Register::EDX, Register::EDX);
    let j_tiny_up_zero = emit_jcc_placeholder(buf, cur_rip, Code::Jne_rel32_64)?;
    emit!(buf, cur_rip, Code::Mov_r32_imm32, Register::EAX, 1u32);
    let j_tiny_done_c = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

    let tiny_zero_target = *cur_rip;
    for patch in [j_tiny_down_zero, j_tiny_up_zero] {
        patch_rel32_here(buf, tiny_zero_target, patch)?;
    }
    emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EAX, Register::EDX);

    let done_target = *cur_rip;
    for patch in [
        j_normal_done, j_nan_done, j_inf_done, j_zero_done, j_overflow_done,
        j_sub_done, j_tiny_done_a, j_tiny_done_b, j_tiny_done_c,
    ] {
        patch_rel32_here(buf, done_target, patch)?;
    }
    emit!(buf, cur_rip, Code::Mov_rm16_r16, out, Register::AX);
    Ok(())
}

fn emit_f16c_scalar(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction) -> Result<()> {
    emit_f16c_prologue(buf, cur_rip, ins)?;

    match ins.mnemonic() {
        Mnemonic::Vcvtph2ps => {
            let dst = ins.op0_register();
            let lanes = if dst.is_ymm() { 8usize } else { 4usize };
            if ins.op1_kind() == OpKind::Register {
                emit!(
                    buf, cur_rip, Code::VEX_Vmovups_xmmm128_xmm,
                    mem_base_disp(Register::RSP, F16C_SOURCE), ins.op1_register()
                );
            } else {
                let len = lanes * 2;
                emit!(
                    buf, cur_rip, Code::Mov_r64_rm64,
                    Register::RAX, mem_base_disp(Register::R11, 0)
                );
                emit!(
                    buf, cur_rip, Code::Mov_rm64_r64,
                    mem_base_disp(Register::RSP, F16C_SOURCE), Register::RAX
                );
                if len == 16 {
                    emit!(
                        buf, cur_rip, Code::Mov_r64_rm64,
                        Register::RCX, mem_base_disp(Register::R11, 8)
                    );
                    emit!(
                        buf, cur_rip, Code::Mov_rm64_r64,
                        mem_base_disp(Register::RSP, F16C_SOURCE + 8), Register::RCX
                    );
                }
            }
            for lane in 0..lanes {
                emit_f16_to_f32_lane(
                    buf, cur_rip, F16C_SOURCE + (lane as i64 * 2),
                    F16C_OUTPUT + (lane as i64 * 4),
                )?;
            }
            let output = mem_base_disp(Register::RSP, F16C_OUTPUT);
            if dst.is_ymm() {
                emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, dst, output);
            } else {
                emit!(buf, cur_rip, Code::VEX_Vmovups_xmm_xmmm128, dst, output);
            }
        }
        Mnemonic::Vcvtps2ph => {
            let src = ins.op1_register();
            let lanes = if src.is_ymm() { 8usize } else { 4usize };
            if src.is_ymm() {
                emit!(
                    buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm,
                    mem_base_disp(Register::RSP, F16C_SOURCE), src
                );
            } else {
                emit!(
                    buf, cur_rip, Code::VEX_Vmovups_xmmm128_xmm,
                    mem_base_disp(Register::RSP, F16C_SOURCE), src
                );
            }
            emit_f16c_rounding_mode(buf, cur_rip, ins.immediate8())?;
            emit!(
                buf, cur_rip, Code::Mov_rm64_imm32,
                mem_base_disp(Register::RSP, F16C_OUTPUT), 0i32
            );
            emit!(
                buf, cur_rip, Code::Mov_rm64_imm32,
                mem_base_disp(Register::RSP, F16C_OUTPUT + 8), 0i32
            );
            for lane in 0..lanes {
                emit_f32_to_f16_lane(
                    buf, cur_rip, F16C_SOURCE + (lane as i64 * 4),
                    F16C_OUTPUT + (lane as i64 * 2),
                )?;
            }
            if ins.op0_kind() == OpKind::Register {
                emit!(
                    buf, cur_rip, Code::VEX_Vmovups_xmm_xmmm128,
                    ins.op0_register(), mem_base_disp(Register::RSP, F16C_OUTPUT)
                );
            } else {
                let len = lanes * 2;
                emit!(
                    buf, cur_rip, Code::Mov_r64_rm64,
                    Register::RAX, mem_base_disp(Register::RSP, F16C_OUTPUT)
                );
                emit!(
                    buf, cur_rip, Code::Mov_rm64_r64,
                    mem_base_disp(Register::R11, 0), Register::RAX
                );
                if len == 16 {
                    emit!(
                        buf, cur_rip, Code::Mov_r64_rm64,
                        Register::RCX, mem_base_disp(Register::RSP, F16C_OUTPUT + 8)
                    );
                    emit!(
                        buf, cur_rip, Code::Mov_rm64_r64,
                        mem_base_disp(Register::R11, 8), Register::RCX
                    );
                }
            }
        }
        _ => bail!("not an F16C conversion: {:?}", ins.mnemonic()),
    }

    emit_f16c_epilogue(buf, cur_rip)
}

// ---------------------------------------------------------------------------
// VCVTPH2PS, vector form
//
// Converts four half-precision lanes at a time with branch-free AVX1 integer
// code. Compared with the scalar lowering above it needs no PUSHFQ/POPFQ and
// no general-purpose register saves (nothing here touches RFLAGS or a GPR),
// and it has no per-lane branches to mispredict. Results are bit-identical to
// hardware VCVTPH2PS, including quieted NaNs, and do not depend on MXCSR.
// ---------------------------------------------------------------------------

const XMM_REGS: [Register; 16] = [
    Register::XMM0, Register::XMM1, Register::XMM2, Register::XMM3,
    Register::XMM4, Register::XMM5, Register::XMM6, Register::XMM7,
    Register::XMM8, Register::XMM9, Register::XMM10, Register::XMM11,
    Register::XMM12, Register::XMM13, Register::XMM14, Register::XMM15,
];
const YMM_REGS: [Register; 16] = [
    Register::YMM0, Register::YMM1, Register::YMM2, Register::YMM3,
    Register::YMM4, Register::YMM5, Register::YMM6, Register::YMM7,
    Register::YMM8, Register::YMM9, Register::YMM10, Register::YMM11,
    Register::YMM12, Register::YMM13, Register::YMM14, Register::YMM15,
];

/// One dword, repeated four times per entry (see `emit_f16_to_f32_vec`).
const F16C_POOL: [u32; 8] = [
    0x0000_8000, // 0: half sign bit
    0x0000_7fff, // 1: half magnitude mask
    0x0000_7bff, // 2: largest finite half magnitude
    0x0000_7c00, // 3: half infinity
    0x0000_03ff, // 4: largest subnormal half magnitude
    0x3800_0000, // 5: 112 << 23, the exponent rebias
    0x0040_0000, // 6: float quiet-NaN bit
    0x3380_0000, // 7: 2^-24, the weight of one subnormal half step
];

fn pool_operand(pool_va: u64, index: usize) -> MemoryOperand {
    MemoryOperand::new(
        Register::RIP,
        Register::None,
        1,
        (pool_va + 16 * index as u64) as i64,
        4,
        false,
        Register::None,
    )
}

/// Converts the four zero-extended half values in `x` (one per dword) to
/// floats in place. `a`, `b` and `c` are scratch registers.
fn emit_f16_to_f32_vec(
    buf: &mut Vec<u8>,
    cur_rip: &mut u64,
    pool_va: u64,
    x: Register,
    a: Register,
    b: Register,
    c: Register,
) -> Result<()> {
    let k = |i: usize| pool_operand(pool_va, i);
    // a = sign, moved to bit 31.
    emit!(buf, cur_rip, Code::VEX_Vpand_xmm_xmm_xmmm128, a, x, k(0));
    emit!(buf, cur_rip, Code::VEX_Vpslld_xmm_xmm_imm8, a, a, 16u32);
    // x = magnitude.
    emit!(buf, cur_rip, Code::VEX_Vpand_xmm_xmm_xmmm128, x, x, k(1));
    // b = normal result: (magnitude << 13) + rebias, rebias doubled for Inf/NaN
    // so that the exponent lands on 255.
    emit!(buf, cur_rip, Code::VEX_Vpslld_xmm_xmm_imm8, b, x, 13u32);
    emit!(buf, cur_rip, Code::VEX_Vpcmpgtd_xmm_xmm_xmmm128, c, x, k(2));
    emit!(buf, cur_rip, Code::VEX_Vpand_xmm_xmm_xmmm128, c, c, k(5));
    emit!(buf, cur_rip, Code::VEX_Vpaddd_xmm_xmm_xmmm128, b, b, c);
    emit!(buf, cur_rip, Code::VEX_Vpaddd_xmm_xmm_xmmm128, b, b, k(5));
    // NaN (magnitude above Inf): set the quiet bit.
    emit!(buf, cur_rip, Code::VEX_Vpcmpgtd_xmm_xmm_xmmm128, c, x, k(3));
    emit!(buf, cur_rip, Code::VEX_Vpand_xmm_xmm_xmmm128, c, c, k(6));
    emit!(buf, cur_rip, Code::VEX_Vpor_xmm_xmm_xmmm128, b, b, c);
    // c = subnormal result: the magnitude is an integer count of 2^-24 steps,
    // exact in a float and never itself subnormal, so DAZ/FTZ cannot touch it.
    // Zero comes out as +0.
    emit!(buf, cur_rip, Code::VEX_Vcvtdq2ps_xmm_xmmm128, c, x);
    emit!(buf, cur_rip, Code::VEX_Vmulps_xmm_xmm_xmmm128, c, c, k(7));
    // x = (magnitude > 0x3ff) ? b : c, then the sign.
    emit!(buf, cur_rip, Code::VEX_Vpcmpgtd_xmm_xmm_xmmm128, x, x, k(4));
    emit!(buf, cur_rip, Code::VEX_Vblendvps_xmm_xmm_xmmm128_xmm, x, c, b, x);
    emit!(buf, cur_rip, Code::VEX_Vorps_xmm_xmm_xmmm128, x, x, a);
    Ok(())
}

fn emit_f16c_ph2ps_vector(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction) -> Result<()> {
    let dst = ins.op0_register();
    let wide = dst.is_ymm();
    let di = dst.number();
    let dx = XMM_REGS[di];

    // 1. Raw halves into the destination before any stack adjustment, so a
    //    memory operand based on RSP needs no displacement fix-up.
    if ins.op1_kind() == OpKind::Register {
        let si = ins.op1_register().number();
        if si != di {
            emit!(buf, cur_rip, Code::VEX_Vmovaps_xmm_xmmm128, dx, XMM_REGS[si]);
        }
    } else {
        let mem = mem_from_ins(ins, 0, 0)?;
        if wide {
            emit!(buf, cur_rip, Code::VEX_Vmovups_xmm_xmmm128, dx, mem);
        } else {
            emit!(buf, cur_rip, Code::VEX_Vmovq_xmm_xmmm64, dx, mem);
        }
    }

    // 2. Scratch registers, saved in full (the VEX.128 writes below would
    //    otherwise zero the upper halves of the program's YMM registers).
    let want = if wide { 4 } else { 3 };
    let scratch: Vec<usize> = (0..16).filter(|&i| i != di).take(want).collect();
    let frame = 32 * want as i64;

    // 3. Constant pool, jumped over.
    let skip = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;
    let pool_va = *cur_rip;
    for k in F16C_POOL {
        for _ in 0..4 {
            buf.extend_from_slice(&k.to_le_bytes());
            *cur_rip += 4;
        }
    }
    patch_rel32_here(buf, *cur_rip, skip)?;

    emit_lea_rsp(buf, cur_rip, -frame)?;
    for (slot, &i) in scratch.iter().enumerate() {
        emit!(
            buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm,
            mem_base_disp(Register::RSP, 32 * slot as i64), YMM_REGS[i]
        );
    }

    let a = XMM_REGS[scratch[0]];
    let b = XMM_REGS[scratch[1]];
    let c = XMM_REGS[scratch[2]];
    if wide {
        let hi = XMM_REGS[scratch[3]];
        // High four halves first (the low ones are still in `dx`).
        emit!(buf, cur_rip, Code::VEX_Vpshufd_xmm_xmmm128_imm8, hi, dx, 0x4eu32);
        emit!(buf, cur_rip, Code::VEX_Vpmovzxwd_xmm_xmmm64, hi, hi);
        emit!(buf, cur_rip, Code::VEX_Vpmovzxwd_xmm_xmmm64, dx, dx);
        emit_f16_to_f32_vec(buf, cur_rip, pool_va, dx, a, b, c)?;
        emit_f16_to_f32_vec(buf, cur_rip, pool_va, hi, a, b, c)?;
        emit!(
            buf, cur_rip, Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8,
            dst, dst, hi, 1u32
        );
    } else {
        emit!(buf, cur_rip, Code::VEX_Vpmovzxwd_xmm_xmmm64, dx, dx);
        emit_f16_to_f32_vec(buf, cur_rip, pool_va, dx, a, b, c)?;
    }

    for (slot, &i) in scratch.iter().enumerate() {
        emit!(
            buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256,
            YMM_REGS[i], mem_base_disp(Register::RSP, 32 * slot as i64)
        );
    }
    emit_lea_rsp(buf, cur_rip, frame)
}

// ---------------------------------------------------------------------------
// VCVTPS2PH, vector form (static rounding modes only)
//
// Branch-free, four lanes at a time, and independent of MXCSR: rounding is done
// in integer arithmetic (normal range) or by exact float scaling plus a manual
// round decision (subnormal range), so MXCSR.RC, DAZ and FTZ cannot change the
// result, as on hardware. `imm8` bit 2 (use MXCSR.RC) is left to the scalar
// lowering, which reads the live MXCSR.
// ---------------------------------------------------------------------------

const F32_TO_F16_POOL: [u32; 17] = [
    0x7fff_ffff, // 0: ABS
    0x0000_8000, // 1: half sign
    0x0000_0001, // 2: one
    0x0000_0fff, // 3: RNE bias
    0x0000_1fff, // 4: round-away bias
    0x0001_c000, // 5: 112 << 10, the exponent rebias in half units
    0x0000_7c00, // 6: half infinity
    0x0000_7bff, // 7: largest finite half
    0x0000_03ff, // 8: half mantissa mask
    0x0000_0200, // 9: half quiet-NaN bit
    0x7f80_0000, // 10: float infinity
    0x7f7f_ffff, // 11: largest finite float
    0x4b80_0000, // 12: 2^24
    0x3f00_0000, // 13: 0.5
    0x0000_0000, // 14: zero
    0x007f_ffff, // 15: largest subnormal float
    0x387f_ffff, // 16: just below the smallest normal half
];

const P_ABS: usize = 0;
const P_SIGN: usize = 1;
const P_ONE: usize = 2;
const P_RNE_BIAS: usize = 3;
const P_AWAY_BIAS: usize = 4;
const P_REBIAS: usize = 5;
const P_INF: usize = 6;
const P_MAX: usize = 7;
const P_MANT: usize = 8;
const P_QUIET: usize = 9;
const P_F32_INF: usize = 10;
const P_F32_MAX: usize = 11;
const P_2P24: usize = 12;
const P_HALF: usize = 13;
const P_ZERO: usize = 14;
const P_F32_SUBMAX: usize = 15;
const P_NORMAL_BELOW: usize = 16;

/// Converts the four floats in `t[0]` to halves (one per dword, zero-extended)
/// in `t[3]`, rounding as `mode` says (0 nearest-even, 1 down, 2 up, 3 toward
/// zero). `t` are seven scratch registers; all of them are clobbered.
fn emit_f32_to_f16_vec(
    buf: &mut Vec<u8>,
    cur_rip: &mut u64,
    pool_va: u64,
    mode: u8,
    t: [Register; 7],
) -> Result<()> {
    let k = |i: usize| pool_operand(pool_va, i);
    let [t0, t1, t2, t3, t4, t5, t6] = t;
    let directed = mode == 1 || mode == 2;

    // t1 = |x| as bits.
    emit!(buf, cur_rip, Code::VEX_Vpand_xmm_xmm_xmmm128, t1, t0, k(P_ABS));
    if directed {
        // t0 = all ones for negative lanes; the sign bit is rebuilt from it last.
        emit!(buf, cur_rip, Code::VEX_Vpsrad_xmm_xmm_imm8, t0, t0, 31u32);
    } else {
        // t2 = sign, as a half sign bit.
        emit!(buf, cur_rip, Code::VEX_Vpsrld_xmm_xmm_imm8, t2, t0, 16u32);
        emit!(buf, cur_rip, Code::VEX_Vpand_xmm_xmm_xmmm128, t2, t2, k(P_SIGN));
    }

    // t3 = result for the half normal range (and overflow), before clamping.
    match mode {
        0 => {
            emit!(buf, cur_rip, Code::VEX_Vpsrld_xmm_xmm_imm8, t3, t1, 13u32);
            emit!(buf, cur_rip, Code::VEX_Vpand_xmm_xmm_xmmm128, t3, t3, k(P_ONE));
            emit!(buf, cur_rip, Code::VEX_Vpaddd_xmm_xmm_xmmm128, t3, t3, k(P_RNE_BIAS));
            emit!(buf, cur_rip, Code::VEX_Vpaddd_xmm_xmm_xmmm128, t3, t3, t1);
        }
        3 => {
            emit!(buf, cur_rip, Code::VEX_Vmovaps_xmm_xmmm128, t3, t1);
        }
        _ => {
            // Round away from zero for positive lanes (up) or negative lanes (down).
            let away = if mode == 2 {
                Code::VEX_Vpandn_xmm_xmm_xmmm128
            } else {
                Code::VEX_Vpand_xmm_xmm_xmmm128
            };
            emit!(buf, cur_rip, away, t3, t0, k(P_AWAY_BIAS));
            emit!(buf, cur_rip, Code::VEX_Vpaddd_xmm_xmm_xmmm128, t3, t3, t1);
        }
    }
    emit!(buf, cur_rip, Code::VEX_Vpsrld_xmm_xmm_imm8, t3, t3, 13u32);
    emit!(buf, cur_rip, Code::VEX_Vpsubd_xmm_xmm_xmmm128, t3, t3, k(P_REBIAS));
    // Clamp overflow to Inf or to the largest finite half, as the direction says.
    match mode {
        0 => emit!(buf, cur_rip, Code::VEX_Vpminud_xmm_xmm_xmmm128, t3, t3, k(P_INF)),
        3 => emit!(buf, cur_rip, Code::VEX_Vpminud_xmm_xmm_xmmm128, t3, t3, k(P_MAX)),
        _ => {
            let pick = if mode == 2 {
                Code::VEX_Vpandn_xmm_xmm_xmmm128
            } else {
                Code::VEX_Vpand_xmm_xmm_xmmm128
            };
            emit!(buf, cur_rip, pick, t4, t0, k(P_ONE));
            emit!(buf, cur_rip, Code::VEX_Vpaddd_xmm_xmm_xmmm128, t4, t4, k(P_MAX));
            emit!(buf, cur_rip, Code::VEX_Vpminud_xmm_xmm_xmmm128, t3, t3, t4);
        }
    }

    // Inf / NaN lanes (NaN keeps its top payload bits and is quieted).
    emit!(buf, cur_rip, Code::VEX_Vpsrld_xmm_xmm_imm8, t4, t1, 13u32);
    emit!(buf, cur_rip, Code::VEX_Vpand_xmm_xmm_xmmm128, t4, t4, k(P_MANT));
    emit!(buf, cur_rip, Code::VEX_Vpcmpgtd_xmm_xmm_xmmm128, t5, t1, k(P_F32_INF));
    emit!(buf, cur_rip, Code::VEX_Vpand_xmm_xmm_xmmm128, t5, t5, k(P_QUIET));
    emit!(buf, cur_rip, Code::VEX_Vpor_xmm_xmm_xmmm128, t4, t4, t5);
    emit!(buf, cur_rip, Code::VEX_Vpor_xmm_xmm_xmmm128, t4, t4, k(P_INF));
    emit!(buf, cur_rip, Code::VEX_Vpcmpgtd_xmm_xmm_xmmm128, t5, t1, k(P_F32_MAX));
    emit!(buf, cur_rip, Code::VEX_Vblendvps_xmm_xmm_xmmm128_xmm, t3, t3, t4, t5);

    // t5 = result for the half subnormal range: |x| * 2^24 rounded by hand.
    // The scaling is exact and the truncation does not depend on MXCSR.RC.
    emit!(buf, cur_rip, Code::VEX_Vmulps_xmm_xmm_xmmm128, t4, t1, k(P_2P24));
    emit!(buf, cur_rip, Code::VEX_Vcvttps2dq_xmm_xmmm128, t5, t4);
    if mode != 3 {
        emit!(buf, cur_rip, Code::VEX_Vcvtdq2ps_xmm_xmmm128, t6, t5);
        emit!(buf, cur_rip, Code::VEX_Vsubps_xmm_xmm_xmmm128, t4, t4, t6); // t4 = fraction
        if mode == 0 {
            // up = (fraction > 0.5) | ((fraction == 0.5) & odd(q)); t0 is free here.
            emit!(buf, cur_rip, Code::VEX_Vcmpps_xmm_xmm_xmmm128_imm8, t6, t4, k(P_HALF), 0x0eu32);
            emit!(buf, cur_rip, Code::VEX_Vcmpps_xmm_xmm_xmmm128_imm8, t4, t4, k(P_HALF), 0x00u32);
            emit!(buf, cur_rip, Code::VEX_Vpslld_xmm_xmm_imm8, t0, t5, 31u32);
            emit!(buf, cur_rip, Code::VEX_Vpsrad_xmm_xmm_imm8, t0, t0, 31u32);
            emit!(buf, cur_rip, Code::VEX_Vpand_xmm_xmm_xmmm128, t4, t4, t0);
            emit!(buf, cur_rip, Code::VEX_Vpor_xmm_xmm_xmmm128, t6, t6, t4);
        } else {
            // up = (fraction > 0 | nonzero float subnormal) in the rounding direction.
            // The second term keeps tiny inputs right when DAZ treats them as zero.
            emit!(buf, cur_rip, Code::VEX_Vcmpps_xmm_xmm_xmmm128_imm8, t6, t4, k(P_ZERO), 0x0eu32);
            emit!(buf, cur_rip, Code::VEX_Vpcmpgtd_xmm_xmm_xmmm128, t4, t1, k(P_ZERO));
            emit!(buf, cur_rip, Code::VEX_Vpcmpgtd_xmm_xmm_xmmm128, t2, t1, k(P_F32_SUBMAX));
            emit!(buf, cur_rip, Code::VEX_Vpandn_xmm_xmm_xmmm128, t2, t2, t4);
            emit!(buf, cur_rip, Code::VEX_Vpor_xmm_xmm_xmmm128, t6, t6, t2);
            if mode == 2 {
                emit!(buf, cur_rip, Code::VEX_Vpandn_xmm_xmm_xmmm128, t6, t0, t6);
            } else {
                emit!(buf, cur_rip, Code::VEX_Vpand_xmm_xmm_xmmm128, t6, t6, t0);
            }
        }
        // The mask is -1 where the lane rounds up: q - (-1) = q + 1.
        emit!(buf, cur_rip, Code::VEX_Vpsubd_xmm_xmm_xmmm128, t5, t5, t6);
    }

    // Normal range or subnormal range, then the sign.
    emit!(buf, cur_rip, Code::VEX_Vpcmpgtd_xmm_xmm_xmmm128, t4, t1, k(P_NORMAL_BELOW));
    emit!(buf, cur_rip, Code::VEX_Vblendvps_xmm_xmm_xmmm128_xmm, t3, t5, t3, t4);
    if directed {
        emit!(buf, cur_rip, Code::VEX_Vpand_xmm_xmm_xmmm128, t2, t0, k(P_SIGN));
    }
    emit!(buf, cur_rip, Code::VEX_Vpor_xmm_xmm_xmmm128, t3, t3, t2);
    Ok(())
}

fn emit_f16c_ps2ph_vector(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction) -> Result<()> {
    let mode = ins.immediate8() & 3;
    let src = ins.op1_register();
    let wide = src.is_ymm();
    let si = src.number();
    let dst_reg = (ins.op0_kind() == OpKind::Register).then(|| ins.op0_register().number());

    // Scratch registers: not the source, not a register destination. The wide
    // form also needs one for the high half and one to hold the low result.
    let want = if wide { 9 } else { 7 };
    let scratch: Vec<usize> = (0..16)
        .filter(|&i| i != si && Some(i) != dst_reg)
        .take(want)
        .collect();
    let frame = 32 * want as i64;

    let skip = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;
    let pool_va = *cur_rip;
    for k in F32_TO_F16_POOL {
        for _ in 0..4 {
            buf.extend_from_slice(&k.to_le_bytes());
            *cur_rip += 4;
        }
    }
    patch_rel32_here(buf, *cur_rip, skip)?;

    emit_lea_rsp(buf, cur_rip, -frame)?;
    for (slot, &i) in scratch.iter().enumerate() {
        emit!(
            buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm,
            mem_base_disp(Register::RSP, 32 * slot as i64), YMM_REGS[i]
        );
    }
    let t: [Register; 7] = std::array::from_fn(|n| XMM_REGS[scratch[n]]);

    // `packed` is the register that ends up holding the packed halves.
    let packed;
    if wide {
        let hi = XMM_REGS[scratch[7]];
        let lo_result = XMM_REGS[scratch[8]];
        emit!(buf, cur_rip, Code::VEX_Vextractf128_xmmm128_ymm_imm8, hi, src, 1u32);
        emit!(buf, cur_rip, Code::VEX_Vmovaps_xmm_xmmm128, t[0], XMM_REGS[si]);
        emit_f32_to_f16_vec(buf, cur_rip, pool_va, mode, t)?;
        emit!(buf, cur_rip, Code::VEX_Vmovaps_xmm_xmmm128, lo_result, t[3]);
        emit!(buf, cur_rip, Code::VEX_Vmovaps_xmm_xmmm128, t[0], hi);
        emit_f32_to_f16_vec(buf, cur_rip, pool_va, mode, t)?;
        emit!(buf, cur_rip, Code::VEX_Vpackusdw_xmm_xmm_xmmm128, t[3], lo_result, t[3]);
        packed = t[3];
    } else {
        emit!(buf, cur_rip, Code::VEX_Vmovaps_xmm_xmmm128, t[0], XMM_REGS[si]);
        emit_f32_to_f16_vec(buf, cur_rip, pool_va, mode, t)?;
        emit!(buf, cur_rip, Code::VEX_Vpackusdw_xmm_xmm_xmmm128, t[3], t[3], t[3]);
        packed = t[3];
    }

    if let Some(d) = dst_reg {
        // Four halves leave the upper 64 bits zero, as the instruction does.
        if wide {
            emit!(buf, cur_rip, Code::VEX_Vmovaps_xmm_xmmm128, XMM_REGS[d], packed);
        } else {
            emit!(buf, cur_rip, Code::VEX_Vmovq_xmm_xmmm64, XMM_REGS[d], packed);
        }
    } else {
        // The stack moved by `frame`; an RSP-based operand must follow it.
        let mem = mem_from_ins(ins, 0, frame)?;
        if wide {
            emit!(buf, cur_rip, Code::VEX_Vmovups_xmmm128_xmm, mem, packed);
        } else {
            emit!(buf, cur_rip, Code::VEX_Vmovq_xmmm64_xmm, mem, packed);
        }
    }

    for (slot, &i) in scratch.iter().enumerate() {
        emit!(
            buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256,
            YMM_REGS[i], mem_base_disp(Register::RSP, 32 * slot as i64)
        );
    }
    emit_lea_rsp(buf, cur_rip, frame)
}

fn emit_f16c(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction) -> Result<()> {
    let plain = ins.encoding() == EncodingKind::VEX && ins.segment_prefix() == Register::None;
    let ph2ps = plain
        && ins.mnemonic() == Mnemonic::Vcvtph2ps
        && ins.op0_register().number() < 16
        && (ins.op1_kind() != OpKind::Register || ins.op1_register().number() < 16);
    // imm8 bit 2 selects MXCSR.RC, which only the scalar lowering reads.
    let ps2ph = plain
        && ins.mnemonic() == Mnemonic::Vcvtps2ph
        && ins.immediate8() & 4 == 0
        && ins.op1_register().number() < 16
        && (ins.op0_kind() != OpKind::Register || ins.op0_register().number() < 16);
    if ph2ps {
        emit_f16c_ph2ps_vector(buf, cur_rip, ins)
    } else if ps2ph {
        emit_f16c_ps2ph_vector(buf, cur_rip, ins)
    } else {
        emit_f16c_scalar(buf, cur_rip, ins)
    }
}

fn can_translate(ins: &Instruction) -> bool {
    if try_in_place_avx1(ins).is_some() {
        return true;
    }
    if ins.is_vsib() {
        return false;
    }
    // Note: segment-prefixed `[rip+...]` or unusual segments aside from standard DS/SS/CS/ES
    // aren't used by AVX2/FMA/BMI code, bail gracefully if encountered.
    if !matches!(
        ins.segment_prefix(),
        Register::None | Register::DS | Register::SS | Register::CS | Register::ES
    ) {
        return false;
    }
    is_f16c(ins)
        || is_broadcast(ins)
        || is_fma(ins)
        || is_bmi_or_zcnt(ins)
        || is_avx2_int_or_permute(ins)
        || matches!(ins.mnemonic(), Mnemonic::Movbe | Mnemonic::Clzero)
}

fn emit_translated_ins(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction) -> Result<()> {
    if is_f16c(ins) {
        emit_f16c(buf, cur_rip, ins)
    } else if ins.mnemonic() == Mnemonic::Clzero {
        emit_clzero(buf, cur_rip, ins)
    } else if ins.mnemonic() == Mnemonic::Movbe {
        emit_movbe(buf, cur_rip, ins)
    } else if is_broadcast(ins) {
        emit_broadcast(buf, cur_rip, ins)
    } else if is_fma(ins) {
        emit_fma(buf, cur_rip, ins)
    } else if is_bmi_or_zcnt(ins) {
        emit_bmi_zcnt(buf, cur_rip, ins)
    } else if is_avx2_int_or_permute(ins) {
        emit_avx2_int(buf, cur_rip, ins)
    } else {
        bail!(
            "ivy_bridge: unsupported translation target at {:#x}: {:?}",
            ins.ip(),
            ins.mnemonic()
        )
    }
}

/// Finds a 5-byte `0xCC` inter-function alignment padding cave within `rel8`
/// reach of `patch_va + 2`. Requires the byte immediately preceding the cave
/// to also be `0xCC` so single-byte `int3` assertion traps are never touched.
fn find_cc_cave(
    sec_va: u64,
    sec_bytes: &[u8],
    patch_va: u64,
    branch_targets: &HashSet<u64>,
    claimed_caves: &mut HashSet<u64>,
) -> Option<u64> {
    if sec_bytes.len() < 6 {
        return None;
    }
    let after_short = patch_va.checked_add(2)?;
    let min_va = after_short.saturating_sub(128).max(sec_va + 1);
    let max_va = after_short
        .saturating_add(127)
        .min(sec_va + sec_bytes.len() as u64 - 5);
    if min_va > max_va {
        return None;
    }
    for cave_va in min_va..=max_va {
        let off = (cave_va - sec_va) as usize;
        if sec_bytes[off - 1] != 0xCC {
            continue;
        }
        if sec_bytes[off..off + 5] != [0xCC; 5] {
            continue;
        }
        if (0..5u64).any(|k| {
            let a = cave_va + k;
            branch_targets.contains(&a) || claimed_caves.contains(&a)
        }) {
            continue;
        }
        for k in 0..5u64 {
            claimed_caves.insert(cave_va + k);
        }
        return Some(cave_va);
    }
    None
}

// ---------------------------------------------------------------------------
// Low-level emission & relocation helpers
// ---------------------------------------------------------------------------

fn encode_into(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction) -> Result<()> {
    let mut enc = Encoder::new(64);
    let len = enc
        .encode(ins, *cur_rip)
        .map_err(|e| anyhow::anyhow!("encode {:?} at {cur_rip:#x}: {e:?}", ins.code()))?;
    let bytes = enc.take_buffer();
    debug_assert_eq!(len, bytes.len());
    buf.extend_from_slice(&bytes);
    *cur_rip += len as u64;
    Ok(())
}

fn emit0(buf: &mut Vec<u8>, cur_rip: &mut u64, code: Code) -> Result<()> {
    encode_into(buf, cur_rip, &Instruction::with(code))
}


fn emit_jmp_abs(buf: &mut Vec<u8>, cur_rip: &mut u64, target: u64) -> Result<()> {
    let ins = Instruction::with_branch(Code::Jmp_rel32_64, target)
        .map_err(|e| anyhow::anyhow!("jmp_rel32 target={target:#x}: {e:?}"))?;
    encode_into(buf, cur_rip, &ins)
}

struct Rel32Patch {
    buf_off: usize,
    after_rip: u64,
}

fn emit_jcc_placeholder(buf: &mut Vec<u8>, cur_rip: &mut u64, code: Code) -> Result<Rel32Patch> {
    let dummy = *cur_rip + 16;
    let ins = Instruction::with_branch(code, dummy)
        .map_err(|e| anyhow::anyhow!("jcc_placeholder {code:?}: {e:?}"))?;
    let start_len = buf.len();
    encode_into(buf, cur_rip, &ins)?;
    let enc_len = buf.len() - start_len;
    Ok(Rel32Patch {
        buf_off: start_len + enc_len - 4,
        after_rip: *cur_rip,
    })
}

fn patch_rel32_here(buf: &mut [u8], cur_rip: u64, patch: Rel32Patch) -> Result<()> {
    let rel = cur_rip as i64 - patch.after_rip as i64;
    let rel32 = i32::try_from(rel)?;
    buf[patch.buf_off..patch.buf_off + 4].copy_from_slice(&rel32.to_le_bytes());
    Ok(())
}

fn mem_base_disp(base: Register, disp: i64) -> MemoryOperand {
    let full = if base.is_gpr32() { 4 } else { 8 };
    let displ_size = if disp == 0 && !matches!(base, Register::RBP | Register::R13) {
        0
    } else if i8::try_from(disp).is_ok() {
        1
    } else {
        full
    };
    MemoryOperand::new(base, Register::None, 1, disp, displ_size, false, Register::None)
}

fn mem_base_index_disp(base: Register, index: Register, scale: u32, disp: i64) -> MemoryOperand {
    let full = if base.is_gpr32() || index.is_gpr32() { 4 } else { 8 };
    let displ_size = if base == Register::None {
        full
    } else if disp == 0 && !matches!(base, Register::RBP | Register::R13) {
        0
    } else if i8::try_from(disp).is_ok() {
        1
    } else {
        full
    };
    MemoryOperand::new(base, index, scale, disp, displ_size, false, Register::None)
}

fn mem_from_ins(ins: &Instruction, extra_disp: i64, sp_off: i64) -> Result<MemoryOperand> {
    let base = ins.memory_base();
    if base == Register::EIP {
        bail!("unsupported 32-bit EIP-relative operand at {:#x}", ins.ip());
    }
    if ins.is_ip_rel_memory_operand() {
        let target = ins
            .ip_rel_memory_address()
            .checked_add_signed(extra_disp)
            .context("RIP-relative address overflow")?;
        return Ok(MemoryOperand::new(
            Register::RIP,
            Register::None,
            1,
            target as i64,
            4,
            false,
            ins.segment_prefix(),
        ));
    }
    let index = ins.memory_index();
    let addr32 = base.is_gpr32() || index.is_gpr32();
    let orig_disp = if addr32 {
        ins.memory_displacement64() as i64
    } else {
        (ins.memory_displacement64() as i32) as i64
    };
    let rsp_adj = if base == Register::RSP { sp_off } else { 0 };
    let new_disp = orig_disp
        .checked_add(extra_disp)
        .and_then(|d| d.checked_add(rsp_adj))
        .context("memory displacement overflow")?;
    let disp = if addr32 {
        if new_disp < i64::from(i32::MIN) || new_disp > i64::from(u32::MAX) {
            bail!("adjusted 32-bit displacement {new_disp:#x} out of range");
        }
        new_disp
    } else {
        let disp32 = i32::try_from(new_disp)
            .with_context(|| format!("adjusted displacement {new_disp:#x} exceeds i32"))?;
        i64::from(disp32)
    };
    let full = if addr32 { 4 } else { 8 };
    let displ_size = if base == Register::None {
        full
    } else if disp == 0 && !matches!(base, Register::RBP | Register::R13 | Register::EBP | Register::R13D) {
        0
    } else if i8::try_from(disp).is_ok() {
        1
    } else {
        full
    };
    Ok(MemoryOperand::new(
        base,
        index,
        ins.memory_index_scale(),
        disp,
        displ_size,
        false,
        ins.segment_prefix(),
    ))
}

fn emit_relocated_ins(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction, sp_off: i64) -> Result<()> {
    if sp_off == 0 || ins.memory_base() != Register::RSP {
        return encode_into(buf, cur_rip, ins);
    }
    let mut copy = *ins;
    let m = mem_from_ins(ins, 0, sp_off)?;
    copy.set_memory_displacement64(m.displacement as u64);
    copy.set_memory_displ_size(m.displ_size);
    encode_into(buf, cur_rip, &copy)
}

fn emit_lea_rsp(buf: &mut Vec<u8>, cur_rip: &mut u64, delta: i64) -> Result<()> {
    emit!(
        buf,
        cur_rip,
        Code::Lea_r64_m,
        Register::RSP,
        mem_base_disp(Register::RSP, delta)
    );
    Ok(())
}

/// Exact static translation of AMD Zen 2 `clzero` (zeroes the 64-byte cache
/// line containing `[rax]` / `[eax]`, aligned down to 64 bytes), preserving
/// all registers and `RFLAGS` using pure AVX1.
fn emit_clzero(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction) -> Result<()> {
    emit0(buf, cur_rip, Code::Pushfq)?;
    emit!(buf, cur_rip, Code::Push_r64, Register::RAX);
    emit_lea_rsp(buf, cur_rip, -32)?;
    emit!(
        buf,
        cur_rip,
        Code::VEX_Vmovups_ymmm256_ymm,
        mem_base_disp(Register::RSP, 0),
        Register::YMM0
    );
    if ins.code() == Code::Clzerod {
        emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::EAX, Register::EAX);
    }
    emit!(buf, cur_rip, Code::And_rm64_imm8, Register::RAX, -64i32);
    emit!(
        buf,
        cur_rip,
        Code::VEX_Vxorps_xmm_xmm_xmmm128,
        Register::XMM0,
        Register::XMM0,
        Register::XMM0
    );
    emit!(
        buf,
        cur_rip,
        Code::VEX_Vmovups_ymmm256_ymm,
        mem_base_disp(Register::RAX, 0),
        Register::YMM0
    );
    emit!(
        buf,
        cur_rip,
        Code::VEX_Vmovups_ymmm256_ymm,
        mem_base_disp(Register::RAX, 32),
        Register::YMM0
    );
    emit!(
        buf,
        cur_rip,
        Code::VEX_Vmovups_ymm_ymmm256,
        Register::YMM0,
        mem_base_disp(Register::RSP, 0)
    );
    emit_lea_rsp(buf, cur_rip, 32)?;
    emit!(buf, cur_rip, Code::Pop_r64, Register::RAX);
    emit0(buf, cur_rip, Code::Popfq)?;
    Ok(())
}

fn xmm_reg(r: Register) -> Register {
    let idx = r.number();
    [
        Register::XMM0, Register::XMM1, Register::XMM2, Register::XMM3,
        Register::XMM4, Register::XMM5, Register::XMM6, Register::XMM7,
        Register::XMM8, Register::XMM9, Register::XMM10, Register::XMM11,
        Register::XMM12, Register::XMM13, Register::XMM14, Register::XMM15,
    ][idx]
}

fn ymm_reg(r: Register) -> Register {
    let idx = r.number();
    [
        Register::YMM0, Register::YMM1, Register::YMM2, Register::YMM3,
        Register::YMM4, Register::YMM5, Register::YMM6, Register::YMM7,
        Register::YMM8, Register::YMM9, Register::YMM10, Register::YMM11,
        Register::YMM12, Register::YMM13, Register::YMM14, Register::YMM15,
    ][idx]
}

const GPR64_POOL: [Register; 15] = [
    Register::R10, Register::R11, Register::RAX, Register::RCX, Register::RDX,
    Register::R8, Register::R9, Register::RBX, Register::RSI, Register::RDI,
    Register::RBP, Register::R12, Register::R13, Register::R14, Register::R15,
];

fn gpr32(r: Register) -> Register {
    match r.full_register() {
        Register::RAX => Register::EAX,
        Register::RCX => Register::ECX,
        Register::RDX => Register::EDX,
        Register::RBX => Register::EBX,
        Register::RSP => Register::ESP,
        Register::RBP => Register::EBP,
        Register::RSI => Register::ESI,
        Register::RDI => Register::EDI,
        Register::R8 => Register::R8D,
        Register::R9 => Register::R9D,
        Register::R10 => Register::R10D,
        Register::R11 => Register::R11D,
        Register::R12 => Register::R12D,
        Register::R13 => Register::R13D,
        Register::R14 => Register::R14D,
        Register::R15 => Register::R15D,
        _ => unreachable!("not a GPR: {r:?}"),
    }
}

fn gpr_lo8(r: Register) -> Register {
    match r.full_register() {
        Register::RAX => Register::AL,
        Register::RCX => Register::CL,
        Register::RDX => Register::DL,
        Register::RBX => Register::BL,
        Register::RSP => Register::SPL,
        Register::RBP => Register::BPL,
        Register::RSI => Register::SIL,
        Register::RDI => Register::DIL,
        Register::R8 => Register::R8L,
        Register::R9 => Register::R9L,
        Register::R10 => Register::R10L,
        Register::R11 => Register::R11L,
        Register::R12 => Register::R12L,
        Register::R13 => Register::R13L,
        Register::R14 => Register::R14L,
        Register::R15 => Register::R15L,
        _ => unreachable!("not a GPR: {r:?}"),
    }
}

fn gpr_sized(r: Register, is_64: bool) -> Register {
    if is_64 { r.full_register() } else { gpr32(r) }
}

fn ins_forbidden_regs(ins: &Instruction) -> Vec<Register> {
    let mut v = Vec::with_capacity(6);
    for op in 0..ins.op_count() {
        if ins.op_kind(op) == OpKind::Register {
            v.push(ins.op_register(op));
        }
    }
    if ins.memory_base() != Register::None {
        v.push(ins.memory_base());
    }
    if ins.memory_index() != Register::None {
        v.push(ins.memory_index());
    }
    v
}

fn pick_ymm(forbidden: &[Register]) -> Register {
    for idx in 0..16 {
        if !forbidden.iter().any(|r| (r.is_xmm() || r.is_ymm()) && r.number() == idx) {
            return [
                Register::YMM0, Register::YMM1, Register::YMM2, Register::YMM3,
                Register::YMM4, Register::YMM5, Register::YMM6, Register::YMM7,
                Register::YMM8, Register::YMM9, Register::YMM10, Register::YMM11,
                Register::YMM12, Register::YMM13, Register::YMM14, Register::YMM15,
            ][idx];
        }
    }
    unreachable!("16 YMM registers cannot all be forbidden")
}

fn pick_gpr(forbidden: &[Register]) -> Register {
    for &cand in &GPR64_POOL {
        if !forbidden.iter().any(|r| r.is_gpr() && r.full_register() == cand) {
            return cand;
        }
    }
    unreachable!("15 GPR registers cannot all be forbidden")
}

fn emit_movbe(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction) -> Result<()> {
    if ins.op0_kind() == OpKind::Register {
        let dst = ins.op0_register();
        let mem = mem_from_ins(ins, 0, 0)?;
        match dst.size() {
            2 => {
                emit!(buf, cur_rip, Code::Mov_r16_rm16, dst, mem);
                emit0(buf, cur_rip, Code::Pushfq)?;
                emit!(buf, cur_rip, Code::Rol_rm16_imm8, dst, 8u32);
                emit0(buf, cur_rip, Code::Popfq)?;
            }
            4 => {
                emit!(buf, cur_rip, Code::Mov_r32_rm32, dst, mem);
                emit!(buf, cur_rip, Code::Bswap_r32, dst);
            }
            8 => {
                emit!(buf, cur_rip, Code::Mov_r64_rm64, dst, mem);
                emit!(buf, cur_rip, Code::Bswap_r64, dst);
            }
            w => bail!("unsupported movbe register width {w}"),
        }
    } else if ins.op0_kind() == OpKind::Memory && ins.op1_kind() == OpKind::Register {
        let src = ins.op1_register();
        let forbidden = ins_forbidden_regs(ins);
        let tmp = pick_gpr(&forbidden);
        match src.size() {
            2 => {
                emit0(buf, cur_rip, Code::Pushfq)?;
                emit!(buf, cur_rip, Code::Push_r64, tmp);
                let mem = mem_from_ins(ins, 0, 16)?;
                let tmp16 = [
                    Register::AX, Register::CX, Register::DX, Register::BX,
                    Register::SP, Register::BP, Register::SI, Register::DI,
                    Register::R8W, Register::R9W, Register::R10W, Register::R11W,
                    Register::R12W, Register::R13W, Register::R14W, Register::R15W,
                ][tmp.number()];
                emit!(buf, cur_rip, Code::Mov_r16_rm16, tmp16, src);
                emit!(buf, cur_rip, Code::Rol_rm16_imm8, tmp16, 8u32);
                emit!(buf, cur_rip, Code::Mov_rm16_r16, mem, tmp16);
                emit!(buf, cur_rip, Code::Pop_r64, tmp);
                emit0(buf, cur_rip, Code::Popfq)?;
            }
            4 => {
                emit!(buf, cur_rip, Code::Push_r64, tmp);
                let mem = mem_from_ins(ins, 0, 8)?;
                emit!(buf, cur_rip, Code::Mov_r32_rm32, gpr32(tmp), src);
                emit!(buf, cur_rip, Code::Bswap_r32, gpr32(tmp));
                emit!(buf, cur_rip, Code::Mov_rm32_r32, mem, gpr32(tmp));
                emit!(buf, cur_rip, Code::Pop_r64, tmp);
            }
            8 => {
                emit!(buf, cur_rip, Code::Push_r64, tmp);
                let mem = mem_from_ins(ins, 0, 8)?;
                emit!(buf, cur_rip, Code::Mov_r64_rm64, tmp, src);
                emit!(buf, cur_rip, Code::Bswap_r64, tmp);
                emit!(buf, cur_rip, Code::Mov_rm64_r64, mem, tmp);
                emit!(buf, cur_rip, Code::Pop_r64, tmp);
            }
            w => bail!("unsupported movbe store width {w}"),
        }
    } else {
        bail!("unsupported movbe operands at {:#x}", ins.ip());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Category B: Broadcasts
// ---------------------------------------------------------------------------

fn is_broadcast(ins: &Instruction) -> bool {
    matches!(
        ins.mnemonic(),
        Mnemonic::Vbroadcastss
            | Mnemonic::Vbroadcastsd
            | Mnemonic::Vpbroadcastb
            | Mnemonic::Vpbroadcastw
            | Mnemonic::Vpbroadcastd
            | Mnemonic::Vpbroadcastq
    )
}

fn emit_broadcast(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction) -> Result<()> {
    let dst = ins.op0_register();
    let dst_x = xmm_reg(dst);
    let dst_y = ymm_reg(dst);
    let is_ymm = dst.is_ymm();
    let op1_mem = ins.op1_kind() == OpKind::Memory;

    match ins.mnemonic() {
        Mnemonic::Vbroadcastss => {
            if op1_mem {
                let m = mem_from_ins(ins, 0, 0)?;
                if is_ymm {
                    emit!(buf, cur_rip, Code::VEX_Vbroadcastss_ymm_m32, dst_y, m);
                } else {
                    emit!(buf, cur_rip, Code::VEX_Vmovss_xmm_m32, dst_x, m);
                    emit!(buf, cur_rip, Code::VEX_Vpermilps_xmm_xmmm128_imm8, dst_x, dst_x, 0u32);
                }
            } else {
                let src_x = xmm_reg(ins.op1_register());
                emit!(buf, cur_rip, Code::VEX_Vpermilps_xmm_xmmm128_imm8, dst_x, src_x, 0u32);
                if is_ymm {
                    emit!(buf, cur_rip, Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8, dst_y, dst_y, dst_x, 1u32);
                }
            }
        }
        Mnemonic::Vbroadcastsd | Mnemonic::Vpbroadcastq => {
            if op1_mem {
                let m = mem_from_ins(ins, 0, 0)?;
                if is_ymm {
                    emit!(buf, cur_rip, Code::VEX_Vbroadcastsd_ymm_m64, dst_y, m);
                } else {
                    emit!(buf, cur_rip, Code::VEX_Vmovddup_xmm_xmmm64, dst_x, m);
                }
            } else {
                let src_x = xmm_reg(ins.op1_register());
                emit!(buf, cur_rip, Code::VEX_Vmovddup_xmm_xmmm64, dst_x, src_x);
                if is_ymm {
                    emit!(buf, cur_rip, Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8, dst_y, dst_y, dst_x, 1u32);
                }
            }
        }
        Mnemonic::Vpbroadcastd => {
            if op1_mem {
                let m = mem_from_ins(ins, 0, 0)?;
                if is_ymm {
                    emit!(buf, cur_rip, Code::VEX_Vbroadcastss_ymm_m32, dst_y, m);
                } else {
                    emit!(buf, cur_rip, Code::VEX_Vmovss_xmm_m32, dst_x, m);
                    emit!(buf, cur_rip, Code::VEX_Vpshufd_xmm_xmmm128_imm8, dst_x, dst_x, 0u32);
                }
            } else {
                let src_x = xmm_reg(ins.op1_register());
                emit!(buf, cur_rip, Code::VEX_Vpshufd_xmm_xmmm128_imm8, dst_x, src_x, 0u32);
                if is_ymm {
                    emit!(buf, cur_rip, Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8, dst_y, dst_y, dst_x, 1u32);
                }
            }
        }
        Mnemonic::Vpbroadcastw => {
            if op1_mem {
                let m = mem_from_ins(ins, 0, 0)?;
                emit!(buf, cur_rip, Code::VEX_Vpinsrw_xmm_xmm_r32m16_imm8, dst_x, dst_x, m, 0u32);
                emit!(buf, cur_rip, Code::VEX_Vpshuflw_xmm_xmmm128_imm8, dst_x, dst_x, 0u32);
            } else {
                let src_x = xmm_reg(ins.op1_register());
                emit!(buf, cur_rip, Code::VEX_Vpshuflw_xmm_xmmm128_imm8, dst_x, src_x, 0u32);
            }
            emit!(buf, cur_rip, Code::VEX_Vpshufd_xmm_xmmm128_imm8, dst_x, dst_x, 0u32);
            if is_ymm {
                emit!(buf, cur_rip, Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8, dst_y, dst_y, dst_x, 1u32);
            }
        }
        Mnemonic::Vpbroadcastb => {
            if op1_mem {
                let m = mem_from_ins(ins, 0, 0)?;
                emit!(buf, cur_rip, Code::VEX_Vpinsrb_xmm_xmm_r32m8_imm8, dst_x, dst_x, m, 0u32);
                emit!(buf, cur_rip, Code::VEX_Vpunpcklbw_xmm_xmm_xmmm128, dst_x, dst_x, dst_x);
            } else {
                let src_x = xmm_reg(ins.op1_register());
                emit!(buf, cur_rip, Code::VEX_Vpunpcklbw_xmm_xmm_xmmm128, dst_x, src_x, src_x);
            }
            emit!(buf, cur_rip, Code::VEX_Vpshuflw_xmm_xmmm128_imm8, dst_x, dst_x, 0u32);
            emit!(buf, cur_rip, Code::VEX_Vpshufd_xmm_xmmm128_imm8, dst_x, dst_x, 0u32);
            if is_ymm {
                emit!(buf, cur_rip, Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8, dst_y, dst_y, dst_x, 1u32);
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Category C: FMA3
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum FmaOp {
    Fmadd,
    Fmsub,
    Fnmadd,
    Fnmsub,
    Fmaddsub,
    Fmsubadd,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FmaOrder {
    O132,
    O213,
    O231,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FmaElem {
    Ss,
    Sd,
    Ps,
    Pd,
}

fn classify_fma(m: Mnemonic) -> Option<(FmaOp, FmaOrder, FmaElem)> {
    use FmaElem::*;
    use FmaOp::*;
    use FmaOrder::*;
    Some(match m {
        Mnemonic::Vfmadd132ps => (Fmadd, O132, Ps),
        Mnemonic::Vfmadd213ps => (Fmadd, O213, Ps),
        Mnemonic::Vfmadd231ps => (Fmadd, O231, Ps),
        Mnemonic::Vfmadd132pd => (Fmadd, O132, Pd),
        Mnemonic::Vfmadd213pd => (Fmadd, O213, Pd),
        Mnemonic::Vfmadd231pd => (Fmadd, O231, Pd),
        Mnemonic::Vfmadd132ss => (Fmadd, O132, Ss),
        Mnemonic::Vfmadd213ss => (Fmadd, O213, Ss),
        Mnemonic::Vfmadd231ss => (Fmadd, O231, Ss),
        Mnemonic::Vfmadd132sd => (Fmadd, O132, Sd),
        Mnemonic::Vfmadd213sd => (Fmadd, O213, Sd),
        Mnemonic::Vfmadd231sd => (Fmadd, O231, Sd),

        Mnemonic::Vfmsub132ps => (Fmsub, O132, Ps),
        Mnemonic::Vfmsub213ps => (Fmsub, O213, Ps),
        Mnemonic::Vfmsub231ps => (Fmsub, O231, Ps),
        Mnemonic::Vfmsub132pd => (Fmsub, O132, Pd),
        Mnemonic::Vfmsub213pd => (Fmsub, O213, Pd),
        Mnemonic::Vfmsub231pd => (Fmsub, O231, Pd),
        Mnemonic::Vfmsub132ss => (Fmsub, O132, Ss),
        Mnemonic::Vfmsub213ss => (Fmsub, O213, Ss),
        Mnemonic::Vfmsub231ss => (Fmsub, O231, Ss),
        Mnemonic::Vfmsub132sd => (Fmsub, O132, Sd),
        Mnemonic::Vfmsub213sd => (Fmsub, O213, Sd),
        Mnemonic::Vfmsub231sd => (Fmsub, O231, Sd),

        Mnemonic::Vfnmadd132ps => (Fnmadd, O132, Ps),
        Mnemonic::Vfnmadd213ps => (Fnmadd, O213, Ps),
        Mnemonic::Vfnmadd231ps => (Fnmadd, O231, Ps),
        Mnemonic::Vfnmadd132pd => (Fnmadd, O132, Pd),
        Mnemonic::Vfnmadd213pd => (Fnmadd, O213, Pd),
        Mnemonic::Vfnmadd231pd => (Fnmadd, O231, Pd),
        Mnemonic::Vfnmadd132ss => (Fnmadd, O132, Ss),
        Mnemonic::Vfnmadd213ss => (Fnmadd, O213, Ss),
        Mnemonic::Vfnmadd231ss => (Fnmadd, O231, Ss),
        Mnemonic::Vfnmadd132sd => (Fnmadd, O132, Sd),
        Mnemonic::Vfnmadd213sd => (Fnmadd, O213, Sd),
        Mnemonic::Vfnmadd231sd => (Fnmadd, O231, Sd),

        Mnemonic::Vfnmsub132ps => (Fnmsub, O132, Ps),
        Mnemonic::Vfnmsub213ps => (Fnmsub, O213, Ps),
        Mnemonic::Vfnmsub231ps => (Fnmsub, O231, Ps),
        Mnemonic::Vfnmsub132pd => (Fnmsub, O132, Pd),
        Mnemonic::Vfnmsub213pd => (Fnmsub, O213, Pd),
        Mnemonic::Vfnmsub231pd => (Fnmsub, O231, Pd),
        Mnemonic::Vfnmsub132ss => (Fnmsub, O132, Ss),
        Mnemonic::Vfnmsub213ss => (Fnmsub, O213, Ss),
        Mnemonic::Vfnmsub231ss => (Fnmsub, O231, Ss),
        Mnemonic::Vfnmsub132sd => (Fnmsub, O132, Sd),
        Mnemonic::Vfnmsub213sd => (Fnmsub, O213, Sd),
        Mnemonic::Vfnmsub231sd => (Fnmsub, O231, Sd),

        Mnemonic::Vfmaddsub132ps => (Fmaddsub, O132, Ps),
        Mnemonic::Vfmaddsub213ps => (Fmaddsub, O213, Ps),
        Mnemonic::Vfmaddsub231ps => (Fmaddsub, O231, Ps),
        Mnemonic::Vfmaddsub132pd => (Fmaddsub, O132, Pd),
        Mnemonic::Vfmaddsub213pd => (Fmaddsub, O213, Pd),
        Mnemonic::Vfmaddsub231pd => (Fmaddsub, O231, Pd),

        Mnemonic::Vfmsubadd132ps => (Fmsubadd, O132, Ps),
        Mnemonic::Vfmsubadd213ps => (Fmsubadd, O213, Ps),
        Mnemonic::Vfmsubadd231ps => (Fmsubadd, O231, Ps),
        Mnemonic::Vfmsubadd132pd => (Fmsubadd, O132, Pd),
        Mnemonic::Vfmsubadd213pd => (Fmsubadd, O213, Pd),
        Mnemonic::Vfmsubadd231pd => (Fmsubadd, O231, Pd),

        _ => return None,
    })
}

fn is_fma(ins: &Instruction) -> bool {
    classify_fma(ins.mnemonic()).is_some()
}

fn emit_fma(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction) -> Result<()> {
    let (op, order, elem) = classify_fma(ins.mnemonic()).expect("checked fma");
    let dst = ins.op0_register();
    let is_ymm = dst.is_ymm();
    let scalar = matches!(elem, FmaElem::Ss | FmaElem::Sd);

    // Source operands: `(reg_a, op_b_idx, op_c_idx)`
    let (a_reg, b_op, c_op) = match order {
        FmaOrder::O132 => (ins.op0_register(), 2u32, 1u32),
        FmaOrder::O213 => (ins.op0_register(), 1u32, 2u32),
        FmaOrder::O231 => (ins.op1_register(), 2u32, 0u32),
    };
    let op_is_mem = |idx: u32| ins.op_kind(idx) == OpKind::Memory;
    let c_aliases_dst = !op_is_mem(c_op) && ins.op_register(c_op).number() == dst.number();

    let (mul_rr, mul_rm, add_rr, add_rm, sub_rr, sub_rm) = match (elem, is_ymm) {
        (FmaElem::Ss, _) => (
            Code::VEX_Vmulss_xmm_xmm_xmmm32,
            Code::VEX_Vmulss_xmm_xmm_xmmm32,
            Code::VEX_Vaddss_xmm_xmm_xmmm32,
            Code::VEX_Vaddss_xmm_xmm_xmmm32,
            Code::VEX_Vsubss_xmm_xmm_xmmm32,
            Code::VEX_Vsubss_xmm_xmm_xmmm32,
        ),
        (FmaElem::Sd, _) => (
            Code::VEX_Vmulsd_xmm_xmm_xmmm64,
            Code::VEX_Vmulsd_xmm_xmm_xmmm64,
            Code::VEX_Vaddsd_xmm_xmm_xmmm64,
            Code::VEX_Vaddsd_xmm_xmm_xmmm64,
            Code::VEX_Vsubsd_xmm_xmm_xmmm64,
            Code::VEX_Vsubsd_xmm_xmm_xmmm64,
        ),
        (FmaElem::Ps, false) => (
            Code::VEX_Vmulps_xmm_xmm_xmmm128,
            Code::VEX_Vmulps_xmm_xmm_xmmm128,
            Code::VEX_Vaddps_xmm_xmm_xmmm128,
            Code::VEX_Vaddps_xmm_xmm_xmmm128,
            Code::VEX_Vsubps_xmm_xmm_xmmm128,
            Code::VEX_Vsubps_xmm_xmm_xmmm128,
        ),
        (FmaElem::Ps, true) => (
            Code::VEX_Vmulps_ymm_ymm_ymmm256,
            Code::VEX_Vmulps_ymm_ymm_ymmm256,
            Code::VEX_Vaddps_ymm_ymm_ymmm256,
            Code::VEX_Vaddps_ymm_ymm_ymmm256,
            Code::VEX_Vsubps_ymm_ymm_ymmm256,
            Code::VEX_Vsubps_ymm_ymm_ymmm256,
        ),
        (FmaElem::Pd, false) => (
            Code::VEX_Vmulpd_xmm_xmm_xmmm128,
            Code::VEX_Vmulpd_xmm_xmm_xmmm128,
            Code::VEX_Vaddpd_xmm_xmm_xmmm128,
            Code::VEX_Vaddpd_xmm_xmm_xmmm128,
            Code::VEX_Vsubpd_xmm_xmm_xmmm128,
            Code::VEX_Vsubpd_xmm_xmm_xmmm128,
        ),
        (FmaElem::Pd, true) => (
            Code::VEX_Vmulpd_ymm_ymm_ymmm256,
            Code::VEX_Vmulpd_ymm_ymm_ymmm256,
            Code::VEX_Vaddpd_ymm_ymm_ymmm256,
            Code::VEX_Vaddpd_ymm_ymm_ymmm256,
            Code::VEX_Vsubpd_ymm_ymm_ymmm256,
            Code::VEX_Vsubpd_ymm_ymm_ymmm256,
        ),
    };
    let addsub_code = match (elem, is_ymm) {
        (FmaElem::Ps, false) => Code::VEX_Vaddsubps_xmm_xmm_xmmm128,
        (FmaElem::Ps, true) => Code::VEX_Vaddsubps_ymm_ymm_ymmm256,
        (FmaElem::Pd, false) => Code::VEX_Vaddsubpd_xmm_xmm_xmmm128,
        (FmaElem::Pd, true) => Code::VEX_Vaddsubpd_ymm_ymm_ymmm256,
        _ => Code::INVALID,
    };

    let emit_op_b_mul = |buf: &mut Vec<u8>, cur_rip: &mut u64, out_reg: Register, sp_off: i64| -> Result<()> {
        if op_is_mem(b_op) {
            emit!(buf, cur_rip, mul_rm, out_reg, a_reg, mem_from_ins(ins, 0, sp_off)?);
        } else {
            emit!(buf, cur_rip, mul_rr, out_reg, a_reg, ins.op_register(b_op));
        }
        Ok(())
    };
    let emit_op_c = |buf: &mut Vec<u8>, cur_rip: &mut u64, code_rr: Code, code_rm: Code, out_reg: Register, lhs: Register, sp_off: i64| -> Result<()> {
        if op_is_mem(c_op) {
            emit!(buf, cur_rip, code_rm, out_reg, lhs, mem_from_ins(ins, 0, sp_off)?);
        } else {
            emit!(buf, cur_rip, code_rr, out_reg, lhs, ins.op_register(c_op));
        }
        Ok(())
    };

    // Fast path: 0 scratch registers, 0 stack touches!
    if order != FmaOrder::O231 && !c_aliases_dst {
        match op {
            FmaOp::Fmadd => {
                emit_op_b_mul(buf, cur_rip, dst, 0)?;
                emit_op_c(buf, cur_rip, add_rr, add_rm, dst, dst, 0)?;
                return Ok(());
            }
            FmaOp::Fmsub => {
                emit_op_b_mul(buf, cur_rip, dst, 0)?;
                emit_op_c(buf, cur_rip, sub_rr, sub_rm, dst, dst, 0)?;
                return Ok(());
            }
            FmaOp::Fmaddsub => {
                emit_op_b_mul(buf, cur_rip, dst, 0)?;
                emit_op_c(buf, cur_rip, addsub_code, addsub_code, dst, dst, 0)?;
                return Ok(());
            }
            FmaOp::Fnmadd if !scalar && !op_is_mem(c_op) => {
                emit_op_b_mul(buf, cur_rip, dst, 0)?;
                emit!(buf, cur_rip, sub_rr, dst, ins.op_register(c_op), dst);
                return Ok(());
            }
            _ => {}
        }
    }

    // Scratch YMM path (always save/restore full 32 bytes for scratch YMMs so upper
    // 128 bits of the scratch register are never clobbered by 128-bit scalar ops).
    let mut forbidden = ins_forbidden_regs(ins);
    let t1_y = pick_ymm(&forbidden);
    forbidden.push(t1_y);
    let t1 = if is_ymm { t1_y } else { xmm_reg(t1_y) };

    let need_t2 = matches!(op, FmaOp::Fnmsub | FmaOp::Fmsubadd)
        || (op == FmaOp::Fnmadd && op_is_mem(c_op));
    let t2_y = if need_t2 { Some(pick_ymm(&forbidden)) } else { None };

    let frame = if t2_y.is_some() { 64i64 } else { 32i64 };
    emit_lea_rsp(buf, cur_rip, -frame)?;
    emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 0), t1_y);
    if let Some(t2y) = t2_y {
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 32), t2y);
    }

    // Product into `t1` (`t1 = A * B`, reads original `A` and `B`).
    emit_op_b_mul(buf, cur_rip, t1, frame)?;

    let emit_scalar_merge = |buf: &mut Vec<u8>, cur_rip: &mut u64, val_x: Register| -> Result<()> {
        let mcode = if elem == FmaElem::Ss {
            Code::VEX_Vmovss_xmm_xmm_xmm
        } else {
            Code::VEX_Vmovsd_xmm_xmm_xmm
        };
        emit!(buf, cur_rip, mcode, dst, dst, val_x);
        Ok(())
    };
    let emit_packed_copy = |buf: &mut Vec<u8>, cur_rip: &mut u64, val: Register| -> Result<()> {
        let code = if is_ymm {
            Code::VEX_Vmovaps_ymm_ymmm256
        } else {
            Code::VEX_Vmovaps_xmm_xmmm128
        };
        emit!(buf, cur_rip, code, dst, val);
        Ok(())
    };
    let emit_sign_mask = |buf: &mut Vec<u8>, cur_rip: &mut u64, mask_y: Register| -> Result<()> {
        let mask_x = xmm_reg(mask_y);
        emit!(buf, cur_rip, Code::VEX_Vpcmpeqd_xmm_xmm_xmmm128, mask_x, mask_x, mask_x);
        if matches!(elem, FmaElem::Ss | FmaElem::Ps) {
            emit!(buf, cur_rip, Code::VEX_Vpslld_xmm_xmm_imm8, mask_x, mask_x, 31u32);
        } else {
            emit!(buf, cur_rip, Code::VEX_Vpsllq_xmm_xmm_imm8, mask_x, mask_x, 63u32);
        }
        if is_ymm {
            emit!(buf, cur_rip, Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8, mask_y, mask_y, mask_x, 1u32);
        }
        Ok(())
    };

    match op {
        FmaOp::Fmadd => {
            if scalar {
                emit_op_c(buf, cur_rip, add_rr, add_rm, t1, t1, frame)?;
                emit_scalar_merge(buf, cur_rip, t1)?;
            } else {
                // Packed: can compute directly into `dst` if C != t1 (always true!).
                emit_op_c(buf, cur_rip, add_rr, add_rm, dst, t1, frame)?;
            }
        }
        FmaOp::Fmsub => {
            emit_op_c(buf, cur_rip, sub_rr, sub_rm, t1, t1, frame)?;
            if scalar {
                emit_scalar_merge(buf, cur_rip, t1)?;
            } else {
                emit_packed_copy(buf, cur_rip, t1)?;
            }
        }
        FmaOp::Fnmadd => {
            if op_is_mem(c_op) {
                let t2y = t2_y.expect("t2 needed for Fnmadd mem");
                let t2 = if is_ymm { t2y } else { xmm_reg(t2y) };
                let load_code = match (elem, is_ymm) {
                    (FmaElem::Ss, _) => Code::VEX_Vmovss_xmm_m32,
                    (FmaElem::Sd, _) => Code::VEX_Vmovsd_xmm_m64,
                    (FmaElem::Ps, false) | (FmaElem::Pd, false) => Code::VEX_Vmovups_xmm_xmmm128,
                    (FmaElem::Ps, true) | (FmaElem::Pd, true) => Code::VEX_Vmovups_ymm_ymmm256,
                };
                emit!(buf, cur_rip, load_code, t2, mem_from_ins(ins, 0, frame)?);
                emit!(buf, cur_rip, sub_rr, t1, t2, t1);
            } else {
                emit!(buf, cur_rip, sub_rr, t1, ins.op_register(c_op), t1);
            }
            if scalar {
                emit_scalar_merge(buf, cur_rip, t1)?;
            } else {
                emit_packed_copy(buf, cur_rip, t1)?;
            }
        }
        FmaOp::Fnmsub => {
            let t2y = t2_y.expect("t2 needed for Fnmsub");
            let t2 = if is_ymm { t2y } else { xmm_reg(t2y) };
            emit_sign_mask(buf, cur_rip, t2y)?;
            emit_op_c(buf, cur_rip, add_rr, add_rm, t1, t1, frame)?;
            let xor_code = match (elem, is_ymm) {
                (FmaElem::Ss, _) | (FmaElem::Ps, false) => Code::VEX_Vxorps_xmm_xmm_xmmm128,
                (FmaElem::Ps, true) => Code::VEX_Vxorps_ymm_ymm_ymmm256,
                (FmaElem::Sd, _) | (FmaElem::Pd, false) => Code::VEX_Vxorpd_xmm_xmm_xmmm128,
                (FmaElem::Pd, true) => Code::VEX_Vxorpd_ymm_ymm_ymmm256,
            };
            emit!(buf, cur_rip, xor_code, t1, t1, t2);
            if scalar {
                emit_scalar_merge(buf, cur_rip, t1)?;
            } else {
                emit_packed_copy(buf, cur_rip, t1)?;
            }
        }
        FmaOp::Fmaddsub => {
            emit_op_c(buf, cur_rip, addsub_code, addsub_code, t1, t1, frame)?;
            emit_packed_copy(buf, cur_rip, t1)?;
        }
        FmaOp::Fmsubadd => {
            let t2y = t2_y.expect("t2 needed for Fmsubadd");
            let t2 = if is_ymm { t2y } else { xmm_reg(t2y) };
            emit_sign_mask(buf, cur_rip, t2y)?;
            let (xor_rr, xor_rm) = match (elem, is_ymm) {
                (FmaElem::Ps, false) => (Code::VEX_Vxorps_xmm_xmm_xmmm128, Code::VEX_Vxorps_xmm_xmm_xmmm128),
                (FmaElem::Ps, true) => (Code::VEX_Vxorps_ymm_ymm_ymmm256, Code::VEX_Vxorps_ymm_ymm_ymmm256),
                (FmaElem::Pd, false) => (Code::VEX_Vxorpd_xmm_xmm_xmmm128, Code::VEX_Vxorpd_xmm_xmm_xmmm128),
                (FmaElem::Pd, true) => (Code::VEX_Vxorpd_ymm_ymm_ymmm256, Code::VEX_Vxorpd_ymm_ymm_ymmm256),
                _ => unreachable!(),
            };
            // t2 = -C (note C cannot be t2 because t2 was picked unused).
            emit_op_c(buf, cur_rip, xor_rr, xor_rm, t2, t2, frame)?;
            emit!(buf, cur_rip, addsub_code, dst, t1, t2);
        }
    }

    if let Some(t2y) = t2_y {
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, t2y, mem_base_disp(Register::RSP, 32));
    }
    emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, t1_y, mem_base_disp(Register::RSP, 0));
    emit_lea_rsp(buf, cur_rip, frame)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Category D: BMI1 / BMI2 / LZCNT / TZCNT
// ---------------------------------------------------------------------------

fn is_bmi_or_zcnt(ins: &Instruction) -> bool {
    matches!(
        ins.mnemonic(),
        Mnemonic::Andn
            | Mnemonic::Blsr
            | Mnemonic::Blsi
            | Mnemonic::Blsmsk
            | Mnemonic::Bextr
            | Mnemonic::Bzhi
            | Mnemonic::Lzcnt
            | Mnemonic::Tzcnt
            | Mnemonic::Shlx
            | Mnemonic::Shrx
            | Mnemonic::Sarx
            | Mnemonic::Rorx
            | Mnemonic::Mulx
            | Mnemonic::Pext
            | Mnemonic::Pdep
    )
}

thread_local! {
    /// Addresses of flag-neutral BMI instructions after which the arithmetic flags are dead.
    static FLAGS_DEAD_AFTER: RefCell<HashSet<u64>> = RefCell::new(HashSet::new());
}

/// BMI instructions that architecturally leave RFLAGS unchanged.
fn is_flag_neutral_bmi(ins: &Instruction) -> bool {
    matches!(
        ins.mnemonic(),
        Mnemonic::Shlx
            | Mnemonic::Shrx
            | Mnemonic::Sarx
            | Mnemonic::Rorx
            | Mnemonic::Mulx
            | Mnemonic::Pext
            | Mnemonic::Pdep
    )
}

fn flags_dead_after(ins: &Instruction) -> bool {
    FLAGS_DEAD_AFTER.with(|set| set.borrow().contains(&ins.ip()))
}

/// Instructions that may leave the flags alone even though they usually write them
/// (a zero shift/rotate count, a REP string operation with RCX = 0).
fn may_keep_flags(ins: &Instruction) -> bool {
    ins.has_rep_prefix()
        || ins.has_repe_prefix()
        || ins.has_repne_prefix()
        || matches!(
            ins.mnemonic(),
            Mnemonic::Shl
                | Mnemonic::Shr
                | Mnemonic::Sar
                | Mnemonic::Sal
                | Mnemonic::Rol
                | Mnemonic::Ror
                | Mnemonic::Rcl
                | Mnemonic::Rcr
                | Mnemonic::Shld
                | Mnemonic::Shrd
        )
}

/// True when, on the fall-through path after `insns[idx]`, every arithmetic flag
/// (CF PF AF ZF SF OF) is certainly overwritten before anything can read it.
/// Anything uncertain (a gap in the decoded stream, a branch, call, return,
/// interrupt, or too long a wait) answers false.
fn arith_flags_dead_after(insns: &[Instruction], idx: usize) -> bool {
    const ARITH: u32 = RflagsBits::OF
        | RflagsBits::SF
        | RflagsBits::ZF
        | RflagsBits::AF
        | RflagsBits::CF
        | RflagsBits::PF;
    let mut unresolved = ARITH;
    let mut expected_ip = insns[idx].next_ip();
    for next in insns[idx + 1..].iter().take(32) {
        if next.is_invalid() || next.ip() != expected_ip {
            return false;
        }
        if next.rflags_read() & unresolved != 0 {
            return false;
        }
        if !may_keep_flags(next) {
            unresolved &= !next.rflags_modified();
        }
        if unresolved == 0 {
            return true;
        }
        if next.flow_control() != FlowControl::Next {
            return false;
        }
        expected_ip = next.next_ip();
    }
    false
}

fn emit_mov_gpr_op(
    buf: &mut Vec<u8>,
    cur_rip: &mut u64,
    dst: Register,
    ins: &Instruction,
    op_idx: u32,
    is_64: bool,
    sp_off: i64,
) -> Result<()> {
    let dst_s = gpr_sized(dst, is_64);
    let code_rr = if is_64 { Code::Mov_r64_rm64 } else { Code::Mov_r32_rm32 };
    if ins.op_kind(op_idx) == OpKind::Memory {
        emit!(buf, cur_rip, code_rr, dst_s, mem_from_ins(ins, 0, sp_off)?);
    } else {
        emit!(buf, cur_rip, code_rr, dst_s, gpr_sized(ins.op_register(op_idx), is_64));
    }
    Ok(())
}

fn emit_bmi_zcnt(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction) -> Result<()> {
    let dst = ins.op0_register();
    let bytes_w = dst.size();
    if bytes_w == 2 && !matches!(ins.mnemonic(), Mnemonic::Lzcnt | Mnemonic::Tzcnt) {
        bail!("unsupported 16-bit BMI op {:?}", ins.mnemonic());
    }
    let is_64 = bytes_w == 8;

    match ins.mnemonic() {
        Mnemonic::Lzcnt | Mnemonic::Tzcnt => {
            let leading = ins.mnemonic() == Mnemonic::Lzcnt;
            let bits = (bytes_w * 8) as u32;
            let (scan_code, xor_imm_code, test_code) = match bits {
                16 => (
                    if leading { Code::Bsr_r16_rm16 } else { Code::Bsf_r16_rm16 },
                    Code::Xor_rm16_imm8,
                    Code::Test_rm16_r16,
                ),
                32 => (
                    if leading { Code::Bsr_r32_rm32 } else { Code::Bsf_r32_rm32 },
                    Code::Xor_rm32_imm8,
                    Code::Test_rm32_r32,
                ),
                64 => (
                    if leading { Code::Bsr_r64_rm64 } else { Code::Bsf_r64_rm64 },
                    Code::Xor_rm64_imm8,
                    Code::Test_rm64_r64,
                ),
                _ => bail!("invalid zcnt width {bits}"),
            };
            if ins.op1_kind() == OpKind::Memory {
                emit!(buf, cur_rip, scan_code, dst, mem_from_ins(ins, 0, 0)?);
            } else {
                emit!(buf, cur_rip, scan_code, dst, ins.op1_register());
            }
            let jnz = emit_jcc_placeholder(buf, cur_rip, Code::Jne_rel32_64)?;
            // Input == 0 path: dst = bits, ZF = 0, SF = 0, OF = 0, CF = 1
            match bits {
                16 => emit!(buf, cur_rip, Code::Mov_r16_imm16, dst, 16u32),
                32 => emit!(buf, cur_rip, Code::Mov_r32_imm32, dst, 32u32),
                64 => emit!(buf, cur_rip, Code::Mov_r64_imm64, dst, 64u64),
                _ => unreachable!(),
            }
            emit!(buf, cur_rip, test_code, dst, dst);
            emit0(buf, cur_rip, Code::Stc)?;
            let jmp_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

            // Input != 0 path:
            patch_rel32_here(buf, *cur_rip, jnz)?;
            if leading {
                // `xor dst, bits - 1` computes `(bits - 1) - bsr` and sets exact ZF, CF=0, OF=0, SF=0.
                emit!(buf, cur_rip, xor_imm_code, dst, (bits - 1) as i32);
            } else {
                // `bsf` placed bit index `0..bits-1` in `dst`; `test` sets exact ZF, clears CF/OF/SF.
                emit!(buf, cur_rip, test_code, dst, dst);
            }
            patch_rel32_here(buf, *cur_rip, jmp_done)?;
            Ok(())
        }

        Mnemonic::Rorx => {
            let imm = ins.immediate8() as u32;
            let dst_s = gpr_sized(dst, is_64);
            let ror_code = if is_64 { Code::Ror_rm64_imm8 } else { Code::Ror_rm32_imm8 };
            if flags_dead_after(ins) {
                emit_mov_gpr_op(buf, cur_rip, dst, ins, 1, is_64, 0)?;
                emit!(buf, cur_rip, ror_code, dst_s, imm);
                return Ok(());
            }
            emit0(buf, cur_rip, Code::Pushfq)?;
            emit_mov_gpr_op(buf, cur_rip, dst, ins, 1, is_64, 8)?;
            emit!(buf, cur_rip, ror_code, dst_s, imm);
            emit0(buf, cur_rip, Code::Popfq)?;
            Ok(())
        }

        Mnemonic::Andn => {
            let src1 = ins.op1_register();
            let forbidden = ins_forbidden_regs(ins);
            let tmp = pick_gpr(&forbidden);
            emit!(buf, cur_rip, Code::Push_r64, tmp);
            emit_mov_gpr_op(buf, cur_rip, tmp, ins, 2, is_64, 8)?;
            emit!(
                buf,
                cur_rip,
                if is_64 { Code::Mov_r64_rm64 } else { Code::Mov_r32_rm32 },
                gpr_sized(dst, is_64),
                gpr_sized(src1, is_64)
            );
            emit!(
                buf,
                cur_rip,
                if is_64 { Code::Not_rm64 } else { Code::Not_rm32 },
                gpr_sized(dst, is_64)
            );
            emit!(
                buf,
                cur_rip,
                if is_64 { Code::And_r64_rm64 } else { Code::And_r32_rm32 },
                gpr_sized(dst, is_64),
                gpr_sized(tmp, is_64)
            );
            emit!(buf, cur_rip, Code::Pop_r64, tmp);
            Ok(())
        }

        Mnemonic::Blsr | Mnemonic::Blsi => {
            let is_blsr = ins.mnemonic() == Mnemonic::Blsr;
            let forbidden = ins_forbidden_regs(ins);
            let tmp = pick_gpr(&forbidden);
            let dst_s = gpr_sized(dst, is_64);
            let tmp_s = gpr_sized(tmp, is_64);
            emit!(buf, cur_rip, Code::Push_r64, tmp);
            emit_mov_gpr_op(buf, cur_rip, tmp, ins, 1, is_64, 8)?;
            emit!(
                buf,
                cur_rip,
                if is_64 { Code::Mov_r64_rm64 } else { Code::Mov_r32_rm32 },
                dst_s,
                tmp_s
            );
            emit!(
                buf,
                cur_rip,
                if is_64 {
                    if is_blsr { Code::Dec_rm64 } else { Code::Neg_rm64 }
                } else {
                    if is_blsr { Code::Dec_rm32 } else { Code::Neg_rm32 }
                },
                dst_s
            );
            // Compute result & set SF, ZF, OF=0, CF=0.
            emit!(
                buf,
                cur_rip,
                if is_64 { Code::And_r64_rm64 } else { Code::And_r32_rm32 },
                dst_s,
                tmp_s
            );
            // Set CF = (orig_src == 0) for BLSR, or (orig_src != 0) for BLSI, keeping SF/ZF/OF!
            emit0(buf, cur_rip, Code::Pushfq)?;
            emit!(
                buf,
                cur_rip,
                if is_64 { Code::Test_rm64_r64 } else { Code::Test_rm32_r32 },
                tmp_s,
                tmp_s
            );
            emit!(
                buf,
                cur_rip,
                if is_blsr { Code::Sete_rm8 } else { Code::Setne_rm8 },
                gpr_lo8(tmp)
            );
            emit!(buf, cur_rip, Code::Or_rm8_r8, mem_base_disp(Register::RSP, 0), gpr_lo8(tmp));
            emit0(buf, cur_rip, Code::Popfq)?;
            emit!(buf, cur_rip, Code::Pop_r64, tmp);
            Ok(())
        }

        Mnemonic::Blsmsk => {
            // dst = (src - 1) ^ src; CF = (src == 0), ZF = 0, SF = MSB(dst), OF = 0
            let forbidden = ins_forbidden_regs(ins);
            let tmp = pick_gpr(&forbidden);
            let dst_s = gpr_sized(dst, is_64);
            let tmp_s = gpr_sized(tmp, is_64);
            emit!(buf, cur_rip, Code::Push_r64, tmp);
            emit_mov_gpr_op(buf, cur_rip, tmp, ins, 1, is_64, 8)?;
            emit!(
                buf,
                cur_rip,
                if is_64 { Code::Mov_r64_rm64 } else { Code::Mov_r32_rm32 },
                dst_s,
                tmp_s
            );
            emit!(buf, cur_rip, if is_64 { Code::Dec_rm64 } else { Code::Dec_rm32 }, dst_s);
            emit!(
                buf,
                cur_rip,
                if is_64 { Code::Xor_r64_rm64 } else { Code::Xor_r32_rm32 },
                dst_s,
                tmp_s
            );
            emit0(buf, cur_rip, Code::Pushfq)?;
            emit!(
                buf,
                cur_rip,
                if is_64 { Code::Test_rm64_r64 } else { Code::Test_rm32_r32 },
                tmp_s,
                tmp_s
            );
            emit!(buf, cur_rip, Code::Sete_rm8, gpr_lo8(tmp));
            emit!(buf, cur_rip, Code::Or_rm8_r8, mem_base_disp(Register::RSP, 0), gpr_lo8(tmp));
            emit0(buf, cur_rip, Code::Popfq)?;
            emit!(buf, cur_rip, Code::Pop_r64, tmp);
            Ok(())
        }

        Mnemonic::Shlx | Mnemonic::Shrx | Mnemonic::Sarx => {
            let dst_s = gpr_sized(dst, is_64);
            let cnt = ins.op2_register();
            let shift_code = match (ins.mnemonic(), is_64) {
                (Mnemonic::Shlx, false) => Code::Shl_rm32_CL,
                (Mnemonic::Shlx, true) => Code::Shl_rm64_CL,
                (Mnemonic::Shrx, false) => Code::Shr_rm32_CL,
                (Mnemonic::Shrx, true) => Code::Shr_rm64_CL,
                (Mnemonic::Sarx, false) => Code::Sar_rm32_CL,
                (Mnemonic::Sarx, true) => Code::Sar_rm64_CL,
                _ => unreachable!(),
            };
            let mov_code = if is_64 { Code::Mov_r64_rm64 } else { Code::Mov_r32_rm32 };
            let flags_dead = flags_dead_after(ins);

            // Flags dead afterwards: shift the destination in place, no flag save.
            if flags_dead && dst.full_register() != Register::RCX && dst.full_register() != cnt.full_register() {
                // The source (a register or a memory operand that may use RCX) is read
                // before RCX is touched.
                emit_mov_gpr_op(buf, cur_rip, dst, ins, 1, is_64, 0)?;
                if cnt.full_register() == Register::RCX {
                    emit!(buf, cur_rip, shift_code, dst_s, Register::CL);
                } else {
                    emit!(buf, cur_rip, Code::Push_r64, Register::RCX);
                    emit!(buf, cur_rip, mov_code, gpr_sized(Register::RCX, is_64), gpr_sized(cnt, is_64));
                    emit!(buf, cur_rip, shift_code, dst_s, Register::CL);
                    emit!(buf, cur_rip, Code::Pop_r64, Register::RCX);
                }
                return Ok(());
            }

            let save_rcx = dst.full_register() != Register::RCX;
            let mut forbidden = ins_forbidden_regs(ins);
            forbidden.push(Register::RCX);
            let tmp = pick_gpr(&forbidden);
            let tmp_s = gpr_sized(tmp, is_64);

            let mut sp_off = 0i64;
            if !flags_dead {
                emit0(buf, cur_rip, Code::Pushfq)?;
                sp_off += 8;
            }
            if save_rcx {
                emit!(buf, cur_rip, Code::Push_r64, Register::RCX);
                sp_off += 8;
            }
            emit!(buf, cur_rip, Code::Push_r64, tmp);
            sp_off += 8;

            emit_mov_gpr_op(buf, cur_rip, tmp, ins, 1, is_64, sp_off)?;
            if cnt.full_register() != Register::RCX {
                emit!(buf, cur_rip, mov_code, gpr_sized(Register::RCX, is_64), gpr_sized(cnt, is_64));
            }
            // Always shift `tmp` (never `RCX`) first, then copy to `dst` so `dst == RCX`
            // cannot clobber `CL` before the shift!
            emit!(buf, cur_rip, shift_code, tmp_s, Register::CL);
            emit!(buf, cur_rip, mov_code, dst_s, tmp_s);
            emit!(buf, cur_rip, Code::Pop_r64, tmp);
            if save_rcx {
                emit!(buf, cur_rip, Code::Pop_r64, Register::RCX);
            }
            if !flags_dead {
                emit0(buf, cur_rip, Code::Popfq)?;
            }
            Ok(())
        }

        Mnemonic::Bextr => {
            let bits = if is_64 { 64i32 } else { 32i32 };
            let dst_s = gpr_sized(dst, is_64);
            let dst32 = gpr32(dst);
            let ctrl = ins.op2_register();
            let save_rcx = dst.full_register() != Register::RCX;
            let mut forbidden = ins_forbidden_regs(ins);
            forbidden.push(Register::RCX);
            let tmp_src = pick_gpr(&forbidden);
            forbidden.push(tmp_src);
            let tmp_len = pick_gpr(&forbidden);
            let tmp_s = gpr_sized(tmp_src, is_64);

            let mut sp_off = 0i64;
            if save_rcx {
                emit!(buf, cur_rip, Code::Push_r64, Register::RCX);
                sp_off += 8;
            }
            emit!(buf, cur_rip, Code::Push_r64, tmp_src);
            sp_off += 8;
            emit!(buf, cur_rip, Code::Push_r64, tmp_len);
            sp_off += 8;

            emit_mov_gpr_op(buf, cur_rip, tmp_src, ins, 1, is_64, sp_off)?;
            emit!(buf, cur_rip, Code::Mov_r32_rm32, gpr32(tmp_len), gpr32(ctrl));
            emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::ECX, gpr32(ctrl));
            // Extract `len = (ctrl >> 8) & 0xff`, `start = cl`.
            emit!(buf, cur_rip, Code::Shr_rm32_imm8, gpr32(tmp_len), 8u32);
            emit!(buf, cur_rip, Code::And_rm32_imm32, gpr32(tmp_len), 0xFFu32);

            // If `start >= bits` or `len == 0` -> zero result.
            emit!(buf, cur_rip, Code::And_rm32_imm32, Register::ECX, 0xFFu32);
            emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::ECX, bits);
            let j_zero_1 = emit_jcc_placeholder(buf, cur_rip, Code::Jae_rel32_64)?;
            emit!(buf, cur_rip, Code::Test_rm32_r32, gpr32(tmp_len), gpr32(tmp_len));
            let j_zero_2 = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;

            emit!(buf, cur_rip, if is_64 { Code::Shr_rm64_CL } else { Code::Shr_rm32_CL }, tmp_s, Register::CL);
            // Mask to `min(len, bits)`: if len >= bits, keep all bits!
            emit!(buf, cur_rip, Code::Cmp_rm32_imm8, gpr32(tmp_len), bits);
            let j_no_mask = emit_jcc_placeholder(buf, cur_rip, Code::Jae_rel32_64)?;
            emit!(buf, cur_rip, Code::Mov_r32_imm32, Register::ECX, bits as u32);
            emit!(buf, cur_rip, Code::Sub_r32_rm32, Register::ECX, gpr32(tmp_len));
            emit!(buf, cur_rip, if is_64 { Code::Shl_rm64_CL } else { Code::Shl_rm32_CL }, tmp_s, Register::CL);
            emit!(buf, cur_rip, if is_64 { Code::Shr_rm64_CL } else { Code::Shr_rm32_CL }, tmp_s, Register::CL);

            patch_rel32_here(buf, *cur_rip, j_no_mask)?;
            emit!(
                buf,
                cur_rip,
                if is_64 { Code::Test_rm64_r64 } else { Code::Test_rm32_r32 },
                tmp_s,
                tmp_s
            );
            emit!(
                buf,
                cur_rip,
                if is_64 { Code::Mov_r64_rm64 } else { Code::Mov_r32_rm32 },
                dst_s,
                tmp_s
            );
            let j_done = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

            patch_rel32_here(buf, *cur_rip, j_zero_1)?;
            patch_rel32_here(buf, *cur_rip, j_zero_2)?;
            emit!(buf, cur_rip, Code::Xor_r32_rm32, dst32, dst32);

            patch_rel32_here(buf, *cur_rip, j_done)?;
            emit!(buf, cur_rip, Code::Pop_r64, tmp_len);
            emit!(buf, cur_rip, Code::Pop_r64, tmp_src);
            if save_rcx {
                emit!(buf, cur_rip, Code::Pop_r64, Register::RCX);
            }
            Ok(())
        }

        Mnemonic::Bzhi => {
            let bits = if is_64 { 64i32 } else { 32i32 };
            let dst_s = gpr_sized(dst, is_64);
            let idx = ins.op2_register();
            let save_rcx = dst.full_register() != Register::RCX;
            let mut forbidden = ins_forbidden_regs(ins);
            forbidden.push(Register::RCX);
            let tmp = pick_gpr(&forbidden);
            forbidden.push(tmp);
            let tmp_cf = pick_gpr(&forbidden);
            let tmp_s = gpr_sized(tmp, is_64);

            let mut sp_off = 0i64;
            if save_rcx {
                emit!(buf, cur_rip, Code::Push_r64, Register::RCX);
                sp_off += 8;
            }
            emit!(buf, cur_rip, Code::Push_r64, tmp);
            sp_off += 8;
            emit!(buf, cur_rip, Code::Push_r64, tmp_cf);
            sp_off += 8;

            emit_mov_gpr_op(buf, cur_rip, tmp, ins, 1, is_64, sp_off)?;
            emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::ECX, gpr32(idx));
            emit!(buf, cur_rip, Code::And_rm32_imm32, Register::ECX, 0xFFu32);
            // Save `cf_flag = (idx[7:0] >= bits)` in `tmp_cf`!
            emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::ECX, bits);
            emit!(buf, cur_rip, Code::Setae_rm8, gpr_lo8(tmp_cf));

            let j_ge_bits = emit_jcc_placeholder(buf, cur_rip, Code::Jae_rel32_64)?;
            emit!(buf, cur_rip, Code::Test_rm32_r32, Register::ECX, Register::ECX);
            let j_zero = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
            emit!(buf, cur_rip, Code::Sub_rm32_imm8, Register::ECX, bits);
            emit!(buf, cur_rip, Code::Neg_rm32, Register::ECX);
            emit!(buf, cur_rip, if is_64 { Code::Shl_rm64_CL } else { Code::Shl_rm32_CL }, tmp_s, Register::CL);
            emit!(buf, cur_rip, if is_64 { Code::Shr_rm64_CL } else { Code::Shr_rm32_CL }, tmp_s, Register::CL);
            let j_test = emit_jcc_placeholder(buf, cur_rip, Code::Jmp_rel32_64)?;

            patch_rel32_here(buf, *cur_rip, j_zero)?;
            emit!(buf, cur_rip, Code::Xor_r32_rm32, gpr32(tmp), gpr32(tmp));

            patch_rel32_here(buf, *cur_rip, j_test)?;
            patch_rel32_here(buf, *cur_rip, j_ge_bits)?;
            emit!(
                buf,
                cur_rip,
                if is_64 { Code::Test_rm64_r64 } else { Code::Test_rm32_r32 },
                tmp_s,
                tmp_s
            );
            emit0(buf, cur_rip, Code::Pushfq)?;
            emit!(buf, cur_rip, Code::Or_rm8_r8, mem_base_disp(Register::RSP, 0), gpr_lo8(tmp_cf));
            emit0(buf, cur_rip, Code::Popfq)?;
            emit!(
                buf,
                cur_rip,
                if is_64 { Code::Mov_r64_rm64 } else { Code::Mov_r32_rm32 },
                dst_s,
                tmp_s
            );

            emit!(buf, cur_rip, Code::Pop_r64, tmp_cf);
            emit!(buf, cur_rip, Code::Pop_r64, tmp);
            if save_rcx {
                emit!(buf, cur_rip, Code::Pop_r64, Register::RCX);
            }
            Ok(())
        }

        Mnemonic::Mulx => {
            let r_hi = ins.op0_register();
            let r_lo = ins.op1_register();
            let mut forbidden = ins_forbidden_regs(ins);
            forbidden.push(Register::RAX);
            forbidden.push(Register::RDX);
            let tmp = pick_gpr(&forbidden);
            let tmp_s = gpr_sized(tmp, is_64);

            // Stack layout while live: [rsp+0]=tmp, [rsp+8]=rdx, [rsp+16]=rax, [rsp+24]=flags
            let flags_dead = flags_dead_after(ins);
            if !flags_dead {
                emit0(buf, cur_rip, Code::Pushfq)?;
            }
            emit!(buf, cur_rip, Code::Push_r64, Register::RAX);
            emit!(buf, cur_rip, Code::Push_r64, Register::RDX);
            emit!(buf, cur_rip, Code::Push_r64, tmp);
            let sp_off: i64 = if flags_dead { 24 } else { 32 };

            emit_mov_gpr_op(buf, cur_rip, tmp, ins, 2, is_64, sp_off)?;
            emit!(
                buf,
                cur_rip,
                if is_64 { Code::Mov_r64_rm64 } else { Code::Mov_r32_rm32 },
                gpr_sized(Register::RAX, is_64),
                gpr_sized(Register::RDX, is_64)
            );
            emit!(buf, cur_rip, if is_64 { Code::Mul_rm64 } else { Code::Mul_rm32 }, tmp_s);

            // Write lo (RAX) first, then hi (RDX). If destination is RAX/RDX/tmp, write into stack slot
            // so final pops load the requested results without clobbering unpopped registers!
            let write_mul_out = |buf: &mut Vec<u8>, cur_rip: &mut u64, dest: Register, src: Register| -> Result<()> {
                let slot = match dest.full_register() {
                    Register::RAX => Some(16i64),
                    Register::RDX => Some(8i64),
                    r if r == tmp => Some(0i64),
                    _ => None,
                };
                if let Some(disp) = slot {
                    // Note 32-bit `mul` already zero-extended RAX/RDX to 64 bits.
                    emit!(buf, cur_rip, Code::Mov_rm64_r64, mem_base_disp(Register::RSP, disp), src.full_register());
                } else {
                    emit!(
                        buf,
                        cur_rip,
                        if is_64 { Code::Mov_r64_rm64 } else { Code::Mov_r32_rm32 },
                        gpr_sized(dest, is_64),
                        gpr_sized(src, is_64)
                    );
                }
                Ok(())
            };
            write_mul_out(buf, cur_rip, r_lo, Register::RAX)?;
            write_mul_out(buf, cur_rip, r_hi, Register::RDX)?;

            emit!(buf, cur_rip, Code::Pop_r64, tmp);
            emit!(buf, cur_rip, Code::Pop_r64, Register::RDX);
            emit!(buf, cur_rip, Code::Pop_r64, Register::RAX);
            if !flags_dead {
                emit0(buf, cur_rip, Code::Popfq)?;
            }
            Ok(())
        }

        Mnemonic::Pext | Mnemonic::Pdep => {
            let is_pext = ins.mnemonic() == Mnemonic::Pext;
            let flags_dead = flags_dead_after(ins);
            let save_rcx = dst.full_register() != Register::RCX;
            let mut forbidden = ins_forbidden_regs(ins);
            forbidden.push(Register::RCX);
            let tmp_src = pick_gpr(&forbidden);
            forbidden.push(tmp_src);
            let tmp_mask = pick_gpr(&forbidden);
            forbidden.push(tmp_mask);
            let tmp_res = pick_gpr(&forbidden);
            forbidden.push(tmp_res);
            let tmp_t = pick_gpr(&forbidden);
            forbidden.push(tmp_t);
            let tmp_bit = pick_gpr(&forbidden);

            let mut sp_off = 0i64;
            if !flags_dead {
                emit0(buf, cur_rip, Code::Pushfq)?;
                sp_off += 8;
            }
            if save_rcx {
                emit!(buf, cur_rip, Code::Push_r64, Register::RCX);
                sp_off += 8;
            }
            for reg in [tmp_src, tmp_mask, tmp_res, tmp_t] {
                emit!(buf, cur_rip, Code::Push_r64, reg);
                sp_off += 8;
            }
            if is_pext {
                emit!(buf, cur_rip, Code::Push_r64, tmp_bit);
                sp_off += 8;
            }

            // Read operands into 64-bit zero-extended scratches cleanly.
            emit_mov_gpr_op(buf, cur_rip, tmp_src, ins, 1, is_64, sp_off)?;
            emit_mov_gpr_op(buf, cur_rip, tmp_mask, ins, 2, is_64, sp_off)?;

            emit!(buf, cur_rip, Code::Xor_r32_rm32, gpr32(tmp_res), gpr32(tmp_res));
            if is_pext {
                emit!(buf, cur_rip, Code::Mov_r32_imm32, gpr32(tmp_bit), 1u32);
            }

            // One iteration per set mask bit, with no data-dependent branch inside.
            let loop_top = *cur_rip;
            emit!(buf, cur_rip, Code::Bsf_r64_rm64, Register::RCX, tmp_mask);
            let j_done = emit_jcc_placeholder(buf, cur_rip, Code::Je_rel32_64)?;
            emit!(buf, cur_rip, Code::Mov_r64_rm64, tmp_t, tmp_src);
            if is_pext {
                // res |= ((src >> pos) & 1) ? bit : 0; bit <<= 1
                emit!(buf, cur_rip, Code::Shr_rm64_CL, tmp_t, Register::CL);
                emit!(buf, cur_rip, Code::And_rm64_imm8, tmp_t, 1i32);
                emit!(buf, cur_rip, Code::Neg_rm64, tmp_t);
                emit!(buf, cur_rip, Code::And_r64_rm64, tmp_t, tmp_bit);
                emit!(buf, cur_rip, Code::Or_r64_rm64, tmp_res, tmp_t);
                emit!(buf, cur_rip, Code::Add_r64_rm64, tmp_bit, tmp_bit);
            } else {
                // res |= (src & 1) << pos; src >>= 1
                emit!(buf, cur_rip, Code::And_rm64_imm8, tmp_t, 1i32);
                emit!(buf, cur_rip, Code::Shl_rm64_CL, tmp_t, Register::CL);
                emit!(buf, cur_rip, Code::Or_r64_rm64, tmp_res, tmp_t);
                emit!(buf, cur_rip, Code::Shr_rm64_imm8, tmp_src, 1u32);
            }
            emit!(buf, cur_rip, Code::Btr_rm64_r64, tmp_mask, Register::RCX);
            emit_jmp_abs(buf, cur_rip, loop_top)?;
            patch_rel32_here(buf, *cur_rip, j_done)?;

            emit!(
                buf,
                cur_rip,
                if is_64 { Code::Mov_r64_rm64 } else { Code::Mov_r32_rm32 },
                gpr_sized(dst, is_64),
                gpr_sized(tmp_res, is_64)
            );

            if is_pext {
                emit!(buf, cur_rip, Code::Pop_r64, tmp_bit);
            }
            for reg in [tmp_t, tmp_res, tmp_mask, tmp_src] {
                emit!(buf, cur_rip, Code::Pop_r64, reg);
            }
            if save_rcx {
                emit!(buf, cur_rip, Code::Pop_r64, Register::RCX);
            }
            if !flags_dead {
                emit0(buf, cur_rip, Code::Popfq)?;
            }
            Ok(())
        }

        _ => bail!("unhandled bmi/zcnt: {:?}", ins.mnemonic()),
    }
}

// ---------------------------------------------------------------------------
// Category E: AVX2 256-bit Integer, Extend, Mask, Permutes & Variable Shifts
// ---------------------------------------------------------------------------

fn avx2_bin128_code(m: Mnemonic) -> Option<Code> {
    use Code::*;
    Some(match m {
        Mnemonic::Vpaddb => VEX_Vpaddb_xmm_xmm_xmmm128,
        Mnemonic::Vpaddw => VEX_Vpaddw_xmm_xmm_xmmm128,
        Mnemonic::Vpaddd => VEX_Vpaddd_xmm_xmm_xmmm128,
        Mnemonic::Vpaddq => VEX_Vpaddq_xmm_xmm_xmmm128,
        Mnemonic::Vpaddsb => VEX_Vpaddsb_xmm_xmm_xmmm128,
        Mnemonic::Vpaddsw => VEX_Vpaddsw_xmm_xmm_xmmm128,
        Mnemonic::Vpaddusb => VEX_Vpaddusb_xmm_xmm_xmmm128,
        Mnemonic::Vpaddusw => VEX_Vpaddusw_xmm_xmm_xmmm128,
        Mnemonic::Vpsubb => VEX_Vpsubb_xmm_xmm_xmmm128,
        Mnemonic::Vpsubw => VEX_Vpsubw_xmm_xmm_xmmm128,
        Mnemonic::Vpsubd => VEX_Vpsubd_xmm_xmm_xmmm128,
        Mnemonic::Vpsubq => VEX_Vpsubq_xmm_xmm_xmmm128,
        Mnemonic::Vpsubsb => VEX_Vpsubsb_xmm_xmm_xmmm128,
        Mnemonic::Vpsubsw => VEX_Vpsubsw_xmm_xmm_xmmm128,
        Mnemonic::Vpsubusb => VEX_Vpsubusb_xmm_xmm_xmmm128,
        Mnemonic::Vpsubusw => VEX_Vpsubusw_xmm_xmm_xmmm128,
        Mnemonic::Vpcmpeqb => VEX_Vpcmpeqb_xmm_xmm_xmmm128,
        Mnemonic::Vpcmpeqw => VEX_Vpcmpeqw_xmm_xmm_xmmm128,
        Mnemonic::Vpcmpeqd => VEX_Vpcmpeqd_xmm_xmm_xmmm128,
        Mnemonic::Vpcmpeqq => VEX_Vpcmpeqq_xmm_xmm_xmmm128,
        Mnemonic::Vpcmpgtb => VEX_Vpcmpgtb_xmm_xmm_xmmm128,
        Mnemonic::Vpcmpgtw => VEX_Vpcmpgtw_xmm_xmm_xmmm128,
        Mnemonic::Vpcmpgtd => VEX_Vpcmpgtd_xmm_xmm_xmmm128,
        Mnemonic::Vpcmpgtq => VEX_Vpcmpgtq_xmm_xmm_xmmm128,
        Mnemonic::Vpminsb => VEX_Vpminsb_xmm_xmm_xmmm128,
        Mnemonic::Vpminsw => VEX_Vpminsw_xmm_xmm_xmmm128,
        Mnemonic::Vpminsd => VEX_Vpminsd_xmm_xmm_xmmm128,
        Mnemonic::Vpminub => VEX_Vpminub_xmm_xmm_xmmm128,
        Mnemonic::Vpminuw => VEX_Vpminuw_xmm_xmm_xmmm128,
        Mnemonic::Vpminud => VEX_Vpminud_xmm_xmm_xmmm128,
        Mnemonic::Vpmaxsb => VEX_Vpmaxsb_xmm_xmm_xmmm128,
        Mnemonic::Vpmaxsw => VEX_Vpmaxsw_xmm_xmm_xmmm128,
        Mnemonic::Vpmaxsd => VEX_Vpmaxsd_xmm_xmm_xmmm128,
        Mnemonic::Vpmaxub => VEX_Vpmaxub_xmm_xmm_xmmm128,
        Mnemonic::Vpmaxuw => VEX_Vpmaxuw_xmm_xmm_xmmm128,
        Mnemonic::Vpmaxud => VEX_Vpmaxud_xmm_xmm_xmmm128,
        Mnemonic::Vpacksswb => VEX_Vpacksswb_xmm_xmm_xmmm128,
        Mnemonic::Vpackuswb => VEX_Vpackuswb_xmm_xmm_xmmm128,
        Mnemonic::Vpackssdw => VEX_Vpackssdw_xmm_xmm_xmmm128,
        Mnemonic::Vpackusdw => VEX_Vpackusdw_xmm_xmm_xmmm128,
        Mnemonic::Vpunpcklbw => VEX_Vpunpcklbw_xmm_xmm_xmmm128,
        Mnemonic::Vpunpckhbw => VEX_Vpunpckhbw_xmm_xmm_xmmm128,
        Mnemonic::Vpunpcklwd => VEX_Vpunpcklwd_xmm_xmm_xmmm128,
        Mnemonic::Vpunpckhwd => VEX_Vpunpckhwd_xmm_xmm_xmmm128,
        Mnemonic::Vpunpckldq => VEX_Vpunpckldq_xmm_xmm_xmmm128,
        Mnemonic::Vpunpckhdq => VEX_Vpunpckhdq_xmm_xmm_xmmm128,
        Mnemonic::Vpunpcklqdq => VEX_Vpunpcklqdq_xmm_xmm_xmmm128,
        Mnemonic::Vpunpckhqdq => VEX_Vpunpckhqdq_xmm_xmm_xmmm128,
        Mnemonic::Vpmullw => VEX_Vpmullw_xmm_xmm_xmmm128,
        Mnemonic::Vpmulhw => VEX_Vpmulhw_xmm_xmm_xmmm128,
        Mnemonic::Vpmulhuw => VEX_Vpmulhuw_xmm_xmm_xmmm128,
        Mnemonic::Vpmulld => VEX_Vpmulld_xmm_xmm_xmmm128,
        Mnemonic::Vpmuludq => VEX_Vpmuludq_xmm_xmm_xmmm128,
        Mnemonic::Vpmuldq => VEX_Vpmuldq_xmm_xmm_xmmm128,
        Mnemonic::Vpmaddwd => VEX_Vpmaddwd_xmm_xmm_xmmm128,
        Mnemonic::Vpsadbw => VEX_Vpsadbw_xmm_xmm_xmmm128,
        Mnemonic::Vphaddw => VEX_Vphaddw_xmm_xmm_xmmm128,
        Mnemonic::Vphaddd => VEX_Vphaddd_xmm_xmm_xmmm128,
        Mnemonic::Vphaddsw => VEX_Vphaddsw_xmm_xmm_xmmm128,
        Mnemonic::Vpshufb => VEX_Vpshufb_xmm_xmm_xmmm128,
        _ => return None,
    })
}

fn avx2_bin128_imm_code(m: Mnemonic) -> Option<Code> {
    match m {
        Mnemonic::Vpalignr => Some(Code::VEX_Vpalignr_xmm_xmm_xmmm128_imm8),
        Mnemonic::Vpblendw => Some(Code::VEX_Vpblendw_xmm_xmm_xmmm128_imm8),
        _ => None,
    }
}

fn avx2_shift128_codes(m: Mnemonic) -> Option<(Option<Code>, Code)> {
    use Code::*;
    Some(match m {
        Mnemonic::Vpsllw => (Some(VEX_Vpsllw_xmm_xmm_xmmm128), VEX_Vpsllw_xmm_xmm_imm8),
        Mnemonic::Vpslld => (Some(VEX_Vpslld_xmm_xmm_xmmm128), VEX_Vpslld_xmm_xmm_imm8),
        Mnemonic::Vpsllq => (Some(VEX_Vpsllq_xmm_xmm_xmmm128), VEX_Vpsllq_xmm_xmm_imm8),
        Mnemonic::Vpsrlw => (Some(VEX_Vpsrlw_xmm_xmm_xmmm128), VEX_Vpsrlw_xmm_xmm_imm8),
        Mnemonic::Vpsrld => (Some(VEX_Vpsrld_xmm_xmm_xmmm128), VEX_Vpsrld_xmm_xmm_imm8),
        Mnemonic::Vpsrlq => (Some(VEX_Vpsrlq_xmm_xmm_xmmm128), VEX_Vpsrlq_xmm_xmm_imm8),
        Mnemonic::Vpsraw => (Some(VEX_Vpsraw_xmm_xmm_xmmm128), VEX_Vpsraw_xmm_xmm_imm8),
        Mnemonic::Vpsrad => (Some(VEX_Vpsrad_xmm_xmm_xmmm128), VEX_Vpsrad_xmm_xmm_imm8),
        Mnemonic::Vpslldq => (None, VEX_Vpslldq_xmm_xmm_imm8),
        Mnemonic::Vpsrldq => (None, VEX_Vpsrldq_xmm_xmm_imm8),
        _ => return None,
    })
}

fn avx2_extend_128(m: Mnemonic) -> Option<(Code, i64)> {
    use Code::*;
    Some(match m {
        Mnemonic::Vpmovsxbw => (VEX_Vpmovsxbw_xmm_xmmm64, 8),
        Mnemonic::Vpmovsxwd => (VEX_Vpmovsxwd_xmm_xmmm64, 8),
        Mnemonic::Vpmovsxdq => (VEX_Vpmovsxdq_xmm_xmmm64, 8),
        Mnemonic::Vpmovsxbd => (VEX_Vpmovsxbd_xmm_xmmm32, 4),
        Mnemonic::Vpmovsxwq => (VEX_Vpmovsxwq_xmm_xmmm32, 4),
        Mnemonic::Vpmovsxbq => (VEX_Vpmovsxbq_xmm_xmmm16, 2),
        Mnemonic::Vpmovzxbw => (VEX_Vpmovzxbw_xmm_xmmm64, 8),
        Mnemonic::Vpmovzxwd => (VEX_Vpmovzxwd_xmm_xmmm64, 8),
        Mnemonic::Vpmovzxdq => (VEX_Vpmovzxdq_xmm_xmmm64, 8),
        Mnemonic::Vpmovzxbd => (VEX_Vpmovzxbd_xmm_xmmm32, 4),
        Mnemonic::Vpmovzxwq => (VEX_Vpmovzxwq_xmm_xmmm32, 4),
        Mnemonic::Vpmovzxbq => (VEX_Vpmovzxbq_xmm_xmmm16, 2),
        _ => return None,
    })
}

fn is_avx2_int_or_permute(ins: &Instruction) -> bool {
    let m = ins.mnemonic();
    avx2_bin128_code(m).is_some()
        || avx2_bin128_imm_code(m).is_some()
        || avx2_shift128_codes(m).is_some()
        || avx2_extend_128(m).is_some()
        || matches!(
            m,
            Mnemonic::Vpshufd
                | Mnemonic::Vpshuflw
                | Mnemonic::Vpshufhw
                | Mnemonic::Vpblendvb
                | Mnemonic::Vpmovmskb
                | Mnemonic::Vpermq
                | Mnemonic::Vpermpd
                | Mnemonic::Vpermd
                | Mnemonic::Vpermps
                | Mnemonic::Vpsllvd
                | Mnemonic::Vpsrlvd
                | Mnemonic::Vpsravd
                | Mnemonic::Vpsllvq
                | Mnemonic::Vpsrlvq
        )
}

fn emit_avx2_int(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction) -> Result<()> {
    let m = ins.mnemonic();

    if let Some(op128) = avx2_bin128_code(m) {
        return emit_split_binary(buf, cur_rip, ins, op128, None);
    }
    if let Some(op128) = avx2_bin128_imm_code(m) {
        return emit_split_binary(buf, cur_rip, ins, op128, Some(ins.immediate8() as u32));
    }

    if m == Mnemonic::Vpblendvb {
        let dst_y = ins.op0_register();
        let src1_y = ins.op1_register();
        let mask_y = ins.op3_register();
        let op2_mem = ins.op2_kind() == OpKind::Memory;
        let mut forbidden = ins_forbidden_regs(ins);
        let t1_y = pick_ymm(&forbidden);
        forbidden.push(t1_y);
        let t2_y = pick_ymm(&forbidden);
        forbidden.push(t2_y);
        let t3_y = if op2_mem { None } else { Some(pick_ymm(&forbidden)) };

        let frame = if t3_y.is_some() { 96i64 } else { 64i64 };
        emit_lea_rsp(buf, cur_rip, -frame)?;
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 0), t1_y);
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 32), t2_y);
        if let Some(t3y) = t3_y {
            emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 64), t3y);
        }

        let (t1_x, t2_x) = (xmm_reg(t1_y), xmm_reg(t2_y));
        emit!(buf, cur_rip, Code::VEX_Vextractf128_xmmm128_ymm_imm8, t1_x, src1_y, 1u32);
        emit!(buf, cur_rip, Code::VEX_Vextractf128_xmmm128_ymm_imm8, t2_x, mask_y, 1u32);
        if op2_mem {
            let hi_mem = mem_from_ins(ins, 16, frame)?;
            emit!(buf, cur_rip, Code::VEX_Vpblendvb_xmm_xmm_xmmm128_xmm, t1_x, t1_x, hi_mem, t2_x);
            let lo_mem = mem_from_ins(ins, 0, frame)?;
            emit!(buf, cur_rip, Code::VEX_Vpblendvb_xmm_xmm_xmmm128_xmm, xmm_reg(dst_y), xmm_reg(src1_y), lo_mem, xmm_reg(mask_y));
        } else {
            let t3_x = xmm_reg(t3_y.expect("t3 for op2 reg"));
            emit!(buf, cur_rip, Code::VEX_Vextractf128_xmmm128_ymm_imm8, t3_x, ins.op2_register(), 1u32);
            emit!(buf, cur_rip, Code::VEX_Vpblendvb_xmm_xmm_xmmm128_xmm, t1_x, t1_x, t3_x, t2_x);
            emit!(buf, cur_rip, Code::VEX_Vpblendvb_xmm_xmm_xmmm128_xmm, xmm_reg(dst_y), xmm_reg(src1_y), xmm_reg(ins.op2_register()), xmm_reg(mask_y));
        }
        emit!(buf, cur_rip, Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8, dst_y, dst_y, t1_x, 1u32);

        if let Some(t3y) = t3_y {
            emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, t3y, mem_base_disp(Register::RSP, 64));
        }
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, t2_y, mem_base_disp(Register::RSP, 32));
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, t1_y, mem_base_disp(Register::RSP, 0));
        emit_lea_rsp(buf, cur_rip, frame)?;
        return Ok(());
    }

    if let Some((regmem_code, imm_code)) = avx2_shift128_codes(m) {
        let dst_y = ins.op0_register();
        let src_y = ins.op1_register();
        let forbidden = ins_forbidden_regs(ins);
        let t1_y = pick_ymm(&forbidden);
        let t1_x = xmm_reg(t1_y);
        let frame = 32i64;

        emit_lea_rsp(buf, cur_rip, -frame)?;
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 0), t1_y);
        emit!(buf, cur_rip, Code::VEX_Vextractf128_xmmm128_ymm_imm8, t1_x, src_y, 1u32);

        if ins.op2_kind() == OpKind::Immediate8 {
            let imm = ins.immediate8() as u32;
            emit!(buf, cur_rip, imm_code, t1_x, t1_x, imm);
            emit!(buf, cur_rip, imm_code, xmm_reg(dst_y), xmm_reg(src_y), imm);
        } else {
            let rcode = regmem_code.context("shift missing reg/mem 128 code")?;
            if ins.op2_kind() == OpKind::Memory {
                let cnt_mem = mem_from_ins(ins, 0, frame)?;
                emit!(buf, cur_rip, rcode, t1_x, t1_x, cnt_mem);
                emit!(buf, cur_rip, rcode, xmm_reg(dst_y), xmm_reg(src_y), cnt_mem);
            } else {
                let cnt_x = xmm_reg(ins.op2_register());
                emit!(buf, cur_rip, rcode, t1_x, t1_x, cnt_x);
                emit!(buf, cur_rip, rcode, xmm_reg(dst_y), xmm_reg(src_y), cnt_x);
            }
        }
        emit!(buf, cur_rip, Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8, dst_y, dst_y, t1_x, 1u32);
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, t1_y, mem_base_disp(Register::RSP, 0));
        emit_lea_rsp(buf, cur_rip, frame)?;
        return Ok(());
    }

    if matches!(m, Mnemonic::Vpshufd | Mnemonic::Vpshuflw | Mnemonic::Vpshufhw) {
        let op128 = match m {
            Mnemonic::Vpshufd => Code::VEX_Vpshufd_xmm_xmmm128_imm8,
            Mnemonic::Vpshuflw => Code::VEX_Vpshuflw_xmm_xmmm128_imm8,
            Mnemonic::Vpshufhw => Code::VEX_Vpshufhw_xmm_xmmm128_imm8,
            _ => unreachable!(),
        };
        let imm = ins.immediate8() as u32;
        let dst_y = ins.op0_register();
        let forbidden = ins_forbidden_regs(ins);
        let t1_y = pick_ymm(&forbidden);
        let t1_x = xmm_reg(t1_y);
        let frame = 32i64;

        emit_lea_rsp(buf, cur_rip, -frame)?;
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 0), t1_y);
        if ins.op1_kind() == OpKind::Memory {
            let hi = mem_from_ins(ins, 16, frame)?;
            let lo = mem_from_ins(ins, 0, frame)?;
            emit!(buf, cur_rip, op128, t1_x, hi, imm);
            emit!(buf, cur_rip, op128, xmm_reg(dst_y), lo, imm);
        } else {
            let src_y = ins.op1_register();
            emit!(buf, cur_rip, Code::VEX_Vextractf128_xmmm128_ymm_imm8, t1_x, src_y, 1u32);
            emit!(buf, cur_rip, op128, t1_x, t1_x, imm);
            emit!(buf, cur_rip, op128, xmm_reg(dst_y), xmm_reg(src_y), imm);
        }
        emit!(buf, cur_rip, Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8, dst_y, dst_y, t1_x, 1u32);
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, t1_y, mem_base_disp(Register::RSP, 0));
        emit_lea_rsp(buf, cur_rip, frame)?;
        return Ok(());
    }

    if let Some((op128, src_half_bytes)) = avx2_extend_128(m) {
        let dst_y = ins.op0_register();
        let forbidden = ins_forbidden_regs(ins);
        let t1_y = pick_ymm(&forbidden);
        let t1_x = xmm_reg(t1_y);
        let frame = 32i64;

        emit_lea_rsp(buf, cur_rip, -frame)?;
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 0), t1_y);
        if ins.op1_kind() == OpKind::Memory {
            let hi = mem_from_ins(ins, src_half_bytes, frame)?;
            let lo = mem_from_ins(ins, 0, frame)?;
            emit!(buf, cur_rip, op128, t1_x, hi);
            emit!(buf, cur_rip, op128, xmm_reg(dst_y), lo);
        } else {
            let src_x = xmm_reg(ins.op1_register());
            match src_half_bytes {
                8 => emit!(buf, cur_rip, Code::VEX_Vpshufd_xmm_xmmm128_imm8, t1_x, src_x, 0xEEu32),
                4 => emit!(buf, cur_rip, Code::VEX_Vpshufd_xmm_xmmm128_imm8, t1_x, src_x, 0x01u32),
                2 => emit!(buf, cur_rip, Code::VEX_Vpshuflw_xmm_xmmm128_imm8, t1_x, src_x, 0x01u32),
                _ => unreachable!(),
            }
            emit!(buf, cur_rip, op128, t1_x, t1_x);
            emit!(buf, cur_rip, op128, xmm_reg(dst_y), src_x);
        }
        emit!(buf, cur_rip, Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8, dst_y, dst_y, t1_x, 1u32);
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, t1_y, mem_base_disp(Register::RSP, 0));
        emit_lea_rsp(buf, cur_rip, frame)?;
        return Ok(());
    }

    if m == Mnemonic::Vpmovmskb {
        let dst = ins.op0_register();
        let src_y = ins.op1_register();
        let forbidden = ins_forbidden_regs(ins);
        let t1_y = pick_ymm(&forbidden);
        let t1_x = xmm_reg(t1_y);
        let tmp = pick_gpr(&forbidden);

        emit0(buf, cur_rip, Code::Pushfq)?;
        emit_lea_rsp(buf, cur_rip, -40)?;
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 0), t1_y);
        emit!(buf, cur_rip, Code::Mov_rm64_r64, mem_base_disp(Register::RSP, 32), tmp);

        emit!(buf, cur_rip, Code::VEX_Vextractf128_xmmm128_ymm_imm8, t1_x, src_y, 1u32);
        emit!(buf, cur_rip, Code::VEX_Vpmovmskb_r32_xmm, gpr32(tmp), t1_x);
        emit!(buf, cur_rip, Code::Shl_rm32_imm8, gpr32(tmp), 16u32);
        emit!(buf, cur_rip, Code::VEX_Vpmovmskb_r32_xmm, gpr32(dst), xmm_reg(src_y));
        emit!(buf, cur_rip, Code::Or_r32_rm32, gpr32(dst), gpr32(tmp));

        emit!(buf, cur_rip, Code::Mov_r64_rm64, tmp, mem_base_disp(Register::RSP, 32));
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, t1_y, mem_base_disp(Register::RSP, 0));
        emit_lea_rsp(buf, cur_rip, 40)?;
        emit0(buf, cur_rip, Code::Popfq)?;
        return Ok(());
    }

    if matches!(m, Mnemonic::Vpermq | Mnemonic::Vpermpd) {
        let dst_y = ins.op0_register();
        let imm = ins.immediate8();
        let forbidden = ins_forbidden_regs(ins);
        let tmp = pick_gpr(&forbidden);
        // Stack: [rsp+0..32]=src, [rsp+32..64]=out, [rsp+64]=saved tmp
        let frame = 72i64;
        emit_lea_rsp(buf, cur_rip, -frame)?;
        emit!(buf, cur_rip, Code::Mov_rm64_r64, mem_base_disp(Register::RSP, 64), tmp);

        if ins.op1_kind() == OpKind::Memory {
            let mem = mem_from_ins(ins, 0, frame)?;
            emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, dst_y, mem);
            emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 0), dst_y);
        } else {
            emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 0), ins.op1_register());
        }
        for k in 0..4i64 {
            let sel = ((imm >> (k * 2)) & 3) as i64;
            emit!(buf, cur_rip, Code::Mov_r64_rm64, tmp, mem_base_disp(Register::RSP, sel * 8));
            emit!(buf, cur_rip, Code::Mov_rm64_r64, mem_base_disp(Register::RSP, 32 + k * 8), tmp);
        }
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, dst_y, mem_base_disp(Register::RSP, 32));
        emit!(buf, cur_rip, Code::Mov_r64_rm64, tmp, mem_base_disp(Register::RSP, 64));
        emit_lea_rsp(buf, cur_rip, frame)?;
        return Ok(());
    }

    if matches!(m, Mnemonic::Vpermd | Mnemonic::Vpermps) {
        let dst_y = ins.op0_register();
        let idx_y = ins.op1_register();
        let mut forbidden = ins_forbidden_regs(ins);
        let r_idx = pick_gpr(&forbidden);
        forbidden.push(r_idx);
        let r_val = pick_gpr(&forbidden);
        // [rsp+0..32]=src, [rsp+32..64]=idx, [rsp+64..96]=out, [rsp+96]=r_idx, [rsp+104]=r_val
        emit0(buf, cur_rip, Code::Pushfq)?;
        let frame = 112i64;
        emit_lea_rsp(buf, cur_rip, -frame)?;
        let sp_off = frame + 8;
        emit!(buf, cur_rip, Code::Mov_rm64_r64, mem_base_disp(Register::RSP, 96), r_idx);
        emit!(buf, cur_rip, Code::Mov_rm64_r64, mem_base_disp(Register::RSP, 104), r_val);
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 32), idx_y);

        if ins.op2_kind() == OpKind::Memory {
            let mem = mem_from_ins(ins, 0, sp_off)?;
            emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, dst_y, mem);
            emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 0), dst_y);
        } else {
            emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 0), ins.op2_register());
        }

        for k in 0..8i64 {
            emit!(buf, cur_rip, Code::Mov_r32_rm32, gpr32(r_idx), mem_base_disp(Register::RSP, 32 + k * 4));
            emit!(buf, cur_rip, Code::And_rm32_imm8, gpr32(r_idx), 7i32);
            emit!(buf, cur_rip, Code::Mov_r32_rm32, gpr32(r_val), mem_base_index_disp(Register::RSP, r_idx, 4, 0));
            emit!(buf, cur_rip, Code::Mov_rm32_r32, mem_base_disp(Register::RSP, 64 + k * 4), gpr32(r_val));
        }
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, dst_y, mem_base_disp(Register::RSP, 64));
        emit!(buf, cur_rip, Code::Mov_r64_rm64, r_val, mem_base_disp(Register::RSP, 104));
        emit!(buf, cur_rip, Code::Mov_r64_rm64, r_idx, mem_base_disp(Register::RSP, 96));
        emit_lea_rsp(buf, cur_rip, frame)?;
        emit0(buf, cur_rip, Code::Popfq)?;
        return Ok(());
    }

    if matches!(
        m,
        Mnemonic::Vpsllvd | Mnemonic::Vpsrlvd | Mnemonic::Vpsravd | Mnemonic::Vpsllvq | Mnemonic::Vpsrlvq
    ) {
        return emit_var_shift(buf, cur_rip, ins);
    }

    bail!("unhandled avx2 int/permute {:?}", ins.mnemonic())
}

fn emit_split_binary(
    buf: &mut Vec<u8>,
    cur_rip: &mut u64,
    ins: &Instruction,
    op128: Code,
    imm8: Option<u32>,
) -> Result<()> {
    let dst_y = ins.op0_register();
    let src1_y = ins.op1_register();
    let op2_mem = ins.op2_kind() == OpKind::Memory;
    let src2_same_as_src1 = !op2_mem && ins.op2_register().number() == src1_y.number();

    let mut forbidden = ins_forbidden_regs(ins);
    let t1_y = pick_ymm(&forbidden);
    forbidden.push(t1_y);
    let t2_y = if op2_mem || src2_same_as_src1 {
        None
    } else {
        Some(pick_ymm(&forbidden))
    };

    let frame = if t2_y.is_some() { 64i64 } else { 32i64 };
    emit_lea_rsp(buf, cur_rip, -frame)?;
    emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 0), t1_y);
    if let Some(t2y) = t2_y {
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RSP, 32), t2y);
    }

    let t1_x = xmm_reg(t1_y);
    emit!(buf, cur_rip, Code::VEX_Vextractf128_xmmm128_ymm_imm8, t1_x, src1_y, 1u32);

    let emit_op = |buf: &mut Vec<u8>, cur_rip: &mut u64, d: Register, a: Register, b_reg: Option<Register>, b_mem: Option<MemoryOperand>| -> Result<()> {
        match (imm8, b_reg, b_mem) {
            (None, Some(r), None) => emit!(buf, cur_rip, op128, d, a, r),
            (None, None, Some(m)) => emit!(buf, cur_rip, op128, d, a, m),
            (Some(i), Some(r), None) => emit!(buf, cur_rip, op128, d, a, r, i),
            (Some(i), None, Some(m)) => emit!(buf, cur_rip, op128, d, a, m, i),
            _ => unreachable!(),
        }
        Ok(())
    };

    if op2_mem {
        let hi = mem_from_ins(ins, 16, frame)?;
        let lo = mem_from_ins(ins, 0, frame)?;
        emit_op(buf, cur_rip, t1_x, t1_x, None, Some(hi))?;
        emit_op(buf, cur_rip, xmm_reg(dst_y), xmm_reg(src1_y), None, Some(lo))?;
    } else if let Some(t2y) = t2_y {
        let t2_x = xmm_reg(t2y);
        let src2_y = ins.op2_register();
        emit!(buf, cur_rip, Code::VEX_Vextractf128_xmmm128_ymm_imm8, t2_x, src2_y, 1u32);
        emit_op(buf, cur_rip, t1_x, t1_x, Some(t2_x), None)?;
        emit_op(buf, cur_rip, xmm_reg(dst_y), xmm_reg(src1_y), Some(xmm_reg(src2_y)), None)?;
    } else {
        emit_op(buf, cur_rip, t1_x, t1_x, Some(t1_x), None)?;
        emit_op(buf, cur_rip, xmm_reg(dst_y), xmm_reg(src1_y), Some(xmm_reg(src1_y)), None)?;
    }

    emit!(buf, cur_rip, Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8, dst_y, dst_y, t1_x, 1u32);
    if let Some(t2y) = t2_y {
        emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, t2y, mem_base_disp(Register::RSP, 32));
    }
    emit!(buf, cur_rip, Code::VEX_Vmovups_ymm_ymmm256, t1_y, mem_base_disp(Register::RSP, 0));
    emit_lea_rsp(buf, cur_rip, frame)?;
    Ok(())
}

fn emit_var_shift(buf: &mut Vec<u8>, cur_rip: &mut u64, ins: &Instruction) -> Result<()> {
    let m = ins.mnemonic();
    let dst = ins.op0_register();
    let src1 = ins.op1_register();
    let is_ymm = dst.is_ymm();
    let is_64 = matches!(m, Mnemonic::Vpsllvq | Mnemonic::Vpsrlvq);
    let lanes: i64 = match (is_ymm, is_64) {
        (false, false) => 4,
        (true, false) => 8,
        (false, true) => 2,
        (true, true) => 4,
    };
    let elem_bytes: i64 = if is_64 { 8 } else { 4 };

    let mut forbidden = ins_forbidden_regs(ins);
    forbidden.push(Register::RCX);
    let r_val = pick_gpr(&forbidden);
    forbidden.push(r_val);
    let r_zero = pick_gpr(&forbidden);

    // [rsp+0..32]=src1, [rsp+32..64]=cnt, [rsp+64..96]=out, [rsp+96]=rcx, [rsp+104]=r_val, [rsp+112]=r_zero
    emit0(buf, cur_rip, Code::Pushfq)?;
    let frame = 120i64;
    emit_lea_rsp(buf, cur_rip, -frame)?;
    let sp_off = frame + 8;

    emit!(buf, cur_rip, Code::Mov_rm64_r64, mem_base_disp(Register::RSP, 96), Register::RCX);
    emit!(buf, cur_rip, Code::Mov_rm64_r64, mem_base_disp(Register::RSP, 104), r_val);
    emit!(buf, cur_rip, Code::Mov_rm64_r64, mem_base_disp(Register::RSP, 112), r_zero);

    let mov_store = if is_ymm {
        Code::VEX_Vmovups_ymmm256_ymm
    } else {
        Code::VEX_Vmovups_xmmm128_xmm
    };
    let mov_load = if is_ymm {
        Code::VEX_Vmovups_ymm_ymmm256
    } else {
        Code::VEX_Vmovups_xmm_xmmm128
    };

    emit!(buf, cur_rip, mov_store, mem_base_disp(Register::RSP, 0), src1);
    if ins.op2_kind() == OpKind::Memory {
        let mem = mem_from_ins(ins, 0, sp_off)?;
        emit!(buf, cur_rip, mov_load, dst, mem);
        emit!(buf, cur_rip, mov_store, mem_base_disp(Register::RSP, 32), dst);
    } else {
        emit!(buf, cur_rip, mov_store, mem_base_disp(Register::RSP, 32), ins.op2_register());
    }

    if m != Mnemonic::Vpsravd {
        emit!(buf, cur_rip, Code::Xor_r32_rm32, gpr32(r_zero), gpr32(r_zero));
    } else {
        emit!(buf, cur_rip, Code::Mov_r32_imm32, gpr32(r_zero), 31u32);
    }

    for k in 0..lanes {
        if is_64 {
            emit!(buf, cur_rip, Code::Mov_r64_rm64, r_val, mem_base_disp(Register::RSP, k * elem_bytes));
            emit!(buf, cur_rip, Code::Mov_r64_rm64, Register::RCX, mem_base_disp(Register::RSP, 32 + k * elem_bytes));
            let scode = match m {
                Mnemonic::Vpsllvq => Code::Shl_rm64_CL,
                Mnemonic::Vpsrlvq => Code::Shr_rm64_CL,
                _ => unreachable!(),
            };
            emit!(buf, cur_rip, scode, r_val, Register::CL);
            emit!(buf, cur_rip, Code::Cmp_rm64_imm8, Register::RCX, 64i32);
            emit!(buf, cur_rip, Code::Cmovae_r64_rm64, r_val, r_zero);
            emit!(buf, cur_rip, Code::Mov_rm64_r64, mem_base_disp(Register::RSP, 64 + k * elem_bytes), r_val);
        } else {
            let v32 = gpr32(r_val);
            emit!(buf, cur_rip, Code::Mov_r32_rm32, v32, mem_base_disp(Register::RSP, k * elem_bytes));
            emit!(buf, cur_rip, Code::Mov_r32_rm32, Register::ECX, mem_base_disp(Register::RSP, 32 + k * elem_bytes));
            if m == Mnemonic::Vpsravd {
                // Clamp shift count cleanly to `min(ecx, 31)`: if `ecx >= 32`, use `31`.
                emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::ECX, 32i32);
                emit!(buf, cur_rip, Code::Cmovae_r32_rm32, Register::ECX, gpr32(r_zero));
                emit!(buf, cur_rip, Code::Sar_rm32_CL, v32, Register::CL);
            } else {
                let scode = match m {
                    Mnemonic::Vpsllvd => Code::Shl_rm32_CL,
                    Mnemonic::Vpsrlvd => Code::Shr_rm32_CL,
                    _ => unreachable!(),
                };
                emit!(buf, cur_rip, scode, v32, Register::CL);
                emit!(buf, cur_rip, Code::Cmp_rm32_imm8, Register::ECX, 32i32);
                emit!(buf, cur_rip, Code::Cmovae_r32_rm32, v32, gpr32(r_zero));
            }
            emit!(buf, cur_rip, Code::Mov_rm32_r32, mem_base_disp(Register::RSP, 64 + k * elem_bytes), v32);
        }
    }

    emit!(buf, cur_rip, mov_load, dst, mem_base_disp(Register::RSP, 64));
    emit!(buf, cur_rip, Code::Mov_r64_rm64, r_zero, mem_base_disp(Register::RSP, 112));
    emit!(buf, cur_rip, Code::Mov_r64_rm64, r_val, mem_base_disp(Register::RSP, 104));
    emit!(buf, cur_rip, Code::Mov_r64_rm64, Register::RCX, mem_base_disp(Register::RSP, 96));
    emit_lea_rsp(buf, cur_rip, frame)?;
    emit0(buf, cur_rip, Code::Popfq)?;
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
    };

    const IVY_CPU: CpuSupport = CpuSupport {
        lzcnt: false,
        avx2: false,
        bmi1: false,
        bmi2: false,
        fma: false,
        movbe: false,
        f16c: false,
        clwb: false,
        clzero: false,
        monitorx: false,
    };

    #[test]
    fn native_exec_clzero_preserves_regs_and_flags() {
        #[repr(align(64))]
        struct Buf([u8; 192]);
        let mut data = Buf([0xAAu8; 192]);
        // Point into the middle of the second 64-byte cache line (+17 bytes)
        let target_ptr = unsafe { data.0.as_mut_ptr().add(64 + 17) as u64 };
        let clzero_ins = Instruction::with(Code::Clzeroq);
        let ret_rax = unsafe {
            run_jit(
                |buf, rip| {
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::RAX, Register::RCX);
                    emit_clzero(buf, rip, &clzero_ins)?;
                    emit0(buf, rip, Code::Retnq)
                },
                |code| {
                    let f: extern "C" fn(u64) -> u64 = std::mem::transmute(code);
                    f(target_ptr)
                },
            )
        };
        assert_eq!(ret_rax, target_ptr, "clzero must preserve RAX");
        assert!(data.0[0..64].iter().all(|&b| b == 0xAA), "preceding line untouched");
        assert!(data.0[64..128].iter().all(|&b| b == 0x00), "target 64-byte line zeroed");
        assert!(data.0[128..192].iter().all(|&b| b == 0xAA), "following line untouched");
    }

    fn assemble(base_ip: u64, build: impl FnOnce(&mut Vec<u8>, &mut u64) -> Result<()>) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut rip = base_ip;
        build(&mut buf, &mut rip).expect("assemble test snippet");
        buf
    }

    unsafe fn run_jit<R>(
        build: impl FnOnce(&mut Vec<u8>, &mut u64) -> Result<()>,
        invoke: impl FnOnce(*const u8) -> R,
    ) -> R {
        let page = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            )
        } as *mut u8;
        assert!(!page.is_null());
        let code = assemble(page as u64, build);
        assert!(code.len() <= 2048);
        unsafe {
            std::ptr::write(page.add(2048) as *mut u32, 0x1234_5678);
            std::ptr::copy_nonoverlapping(code.as_ptr(), page, code.len());
            rewrite_sections(
                "jit_test",
                page as usize,
                4096,
                HashSet::new(),
                &[(page as usize, code.len())],
                &IVY_CPU,
            )
            .expect("rewrite jit test");
        }
        // Assert no unsupported AVX2/FMA/BMI/LZCNT remains in the patched main region!
        let patched = unsafe { std::slice::from_raw_parts(page, code.len()) };
        let mut dec = Decoder::with_ip(64, patched, page as u64, DecoderOptions::NONE);
        while dec.can_decode() {
            let ins = dec.decode();
            assert!(!ins.is_invalid(), "invalid patched ins at {:#x}", ins.ip());
            assert!(
                !is_unsupported(&ins, &IVY_CPU),
                "untranslated ins remaining at {:#x}: {:?}",
                ins.ip(),
                ins.mnemonic()
            );
        }
        let res = invoke(page);
        unsafe { VirtualFree(page as _, 0, MEM_RELEASE) };
        res
    }

    #[test]
    fn f16c_is_statically_lowered_to_baseline_instructions() {
        // The first encoding is the Sandy Bridge crash-log VCVTPS2PH.
        // The second is VCVTPH2PS XMM0, XMM1.
        for bytes in [
            &[0xC4, 0xE3, 0x79, 0x1D, 0xF0, 0x03][..],
            &[0xC4, 0xE2, 0x79, 0x13, 0xC1][..],
        ] {
            let mut decoder = Decoder::with_ip(64, bytes, 0x1000, DecoderOptions::NONE);
            let ins = decoder.decode();
            assert!(!ins.is_invalid());
            assert!(is_f16c(&ins));
            assert!(is_unsupported(&ins, &IVY_CPU));
            assert!(can_translate(&ins), "F16C must be lowered before execution");

            let emitted = assemble(0x2000, |buf, rip| emit_f16c(buf, rip, &ins));
            let mut lowered = Decoder::with_ip(64, &emitted, 0x2000, DecoderOptions::NONE);
            while lowered.can_decode() {
                let op = lowered.decode();
                assert!(!op.is_invalid(), "invalid emitted lowering at {:#x}", op.ip());
                assert!(!is_unsupported(&op, &IVY_CPU), "unsupported op remains: {:?}", op.mnemonic());
                assert_ne!(op.mnemonic(), Mnemonic::Ud2);
                // The vector lowering jumps over its constant pool; do not decode the data.
                if op.mnemonic() == Mnemonic::Jmp
                    && op.near_branch_target() == op.next_ip() + (F16C_POOL.len() * 16) as u64
                {
                    let target = op.near_branch_target();
                    lowered.set_position((target - 0x2000) as usize).unwrap();
                    lowered.set_ip(target);
                }
            }
        }
    }

    #[target_feature(enable = "f16c,avx")]
    unsafe fn hardware_ph2ps(halves: &[u16; 8]) -> [u32; 8] {
        let wide = unsafe { std::arch::x86_64::_mm256_cvtph_ps(std::arch::x86_64::_mm_loadu_si128(halves.as_ptr() as *const _)) };
        let mut out = [0u32; 8];
        unsafe { std::arch::x86_64::_mm256_storeu_ps(out.as_mut_ptr() as *mut f32, wide) };
        out
    }

    #[target_feature(enable = "f16c,avx")]
    unsafe fn hardware_ps2ph(mode: u8, floats: &[f32; 4]) -> [u16; 4] {
        use std::arch::x86_64::*;
        let v = unsafe { _mm_loadu_ps(floats.as_ptr()) };
        let r = match mode {
            0 => _mm_cvtps_ph::<0>(v),
            1 => _mm_cvtps_ph::<1>(v),
            2 => _mm_cvtps_ph::<2>(v),
            _ => _mm_cvtps_ph::<3>(v),
        };
        let mut out = [0u16; 4];
        unsafe { _mm_storel_epi64(out.as_mut_ptr() as *mut _, r) };
        out
    }

    /// Every half value through the vector VCVTPH2PS lowering (XMM and YMM
    /// destinations), compared bit for bit with the hardware instruction.
    #[test]
    fn native_exec_f16c_ph2ps_vector_matches_hardware_for_all_halves() {
        if !std::arch::is_x86_feature_detected!("f16c") {
            return;
        }
        for (bytes, wide) in [
            (&[0xC4u8, 0xE2, 0x79, 0x13, 0xC1][..], false), // vcvtph2ps xmm0, xmm1
            (&[0xC4u8, 0xE2, 0x7D, 0x13, 0xC1][..], true),  // vcvtph2ps ymm0, xmm1
        ] {
            let mut decoder = Decoder::with_ip(64, bytes, 0x1000, DecoderOptions::NONE);
            let ins = decoder.decode();
            assert_eq!(ins.mnemonic(), Mnemonic::Vcvtph2ps);
            let mut mismatches = 0u32;
            unsafe {
                run_jit(
                    |buf, rip| {
                        emit!(buf, rip, Code::VEX_Vmovups_xmm_xmmm128, Register::XMM1, mem_base_disp(Register::RCX, 0));
                        encode_into(buf, rip, &ins)?;
                        emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RDX, 0), Register::YMM0);
                        emit0(buf, rip, Code::Retnq)
                    },
                    |code| {
                        let f: extern "C" fn(*const u16, *mut u32) = std::mem::transmute(code);
                        for base in (0..65536u32).step_by(8) {
                            let mut halves = [0u16; 8];
                            for (i, h) in halves.iter_mut().enumerate() {
                                *h = (base + i as u32) as u16;
                            }
                            let mut got = [0u32; 8];
                            f(halves.as_ptr(), got.as_mut_ptr());
                            let want = hardware_ph2ps(&halves);
                            let lanes = if wide { 8 } else { 4 };
                            for i in 0..8 {
                                let expected = if i < lanes { want[i] } else { 0 };
                                if got[i] != expected {
                                    mismatches += 1;
                                }
                            }
                        }
                    },
                );
            }
            assert_eq!(mismatches, 0, "vector VCVTPH2PS (wide={wide}) differs from hardware");
        }
    }

    /// A dense sweep of floats, plus the rounding and overflow boundaries,
    /// through the vector VCVTPS2PH lowering in all four static rounding modes.
    #[test]
    fn native_exec_f16c_ps2ph_vector_matches_hardware() {
        if !std::arch::is_x86_feature_detected!("f16c") {
            return;
        }
        let mut edges: Vec<u32> = vec![
            0, 0x8000_0000, 1, 0x007f_ffff, 0x0080_0000, 0x3300_0000, 0x3380_0000, 0x3380_0001,
            0x3400_0000, 0x387f_e000, 0x387f_ffff, 0x3880_0000, 0x3880_1000, 0x477f_e000,
            0x477f_efff, 0x477f_f000, 0x477f_ffff, 0x4780_0000, 0x7f7f_ffff, 0x7f80_0000,
            0x7f80_0001, 0x7fc0_0000, 0x7fff_ffff,
        ];
        let negatives: Vec<u32> = edges.iter().map(|e| e | 0x8000_0000).collect();
        edges.extend(negatives);

        for mode in 0u8..4 {
            let bytes = [0xC4u8, 0xE3, 0x79, 0x1D, 0xF0, mode]; // vcvtps2ph xmm0, xmm6, mode
            let mut decoder = Decoder::with_ip(64, &bytes, 0x1000, DecoderOptions::NONE);
            let ins = decoder.decode();
            assert_eq!(ins.mnemonic(), Mnemonic::Vcvtps2ph);
            let mut mismatches = 0u32;
            unsafe {
                run_jit(
                    |buf, rip| {
                        emit!(buf, rip, Code::VEX_Vmovups_xmm_xmmm128, Register::XMM6, mem_base_disp(Register::RCX, 0));
                        encode_into(buf, rip, &ins)?;
                        emit!(buf, rip, Code::VEX_Vmovups_xmmm128_xmm, mem_base_disp(Register::RDX, 0), Register::XMM0);
                        emit0(buf, rip, Code::Retnq)
                    },
                    |code| {
                        let f: extern "C" fn(*const f32, *mut u16) = std::mem::transmute(code);
                        let mut check = |lanes: [u32; 4]| {
                            let floats = lanes.map(f32::from_bits);
                            let mut got = [0xA5A5u16; 8];
                            f(floats.as_ptr(), got.as_mut_ptr());
                            let want = hardware_ps2ph(mode, &floats);
                            if got[..4] != want || got[4..] != [0; 4] {
                                mismatches += 1;
                            }
                        };
                        for chunk in edges.chunks(4) {
                            for rotation in 0..4 {
                                let mut lanes = [0u32; 4];
                                for (i, lane) in lanes.iter_mut().enumerate() {
                                    *lane = chunk[(i + rotation) % chunk.len()];
                                }
                                check(lanes);
                            }
                        }
                        // 2^22 calls x 4 lanes, stride chosen to be coprime with 2^32.
                        for i in 0..(1u32 << 22) {
                            let b = i.wrapping_mul(4);
                            check([0, 1, 2, 3].map(|k| (b + k).wrapping_mul(257)));
                        }
                    },
                );
            }
            assert_eq!(mismatches, 0, "vector VCVTPS2PH mode {mode} differs from hardware");
        }
    }

    fn decode_sequence(bytes: &[u8]) -> Vec<Instruction> {
        let mut decoder = Decoder::with_ip(64, bytes, 0x1000, DecoderOptions::NONE);
        let mut out = Vec::new();
        while decoder.can_decode() {
            out.push(decoder.decode());
        }
        out
    }

    #[test]
    fn flag_liveness_after_flag_neutral_bmi() {
        const SHLX: &[u8] = &[0xC4, 0xE2, 0x71, 0xF7, 0xC3]; // shlx eax, ebx, ecx
        let dead: &[&[&[u8]]] = &[
            &[&[0x39, 0xD8]],                                  // cmp eax, ebx
            &[&[0x83, 0xC0, 0x01], &[0x72, 0x00]],             // add eax, 1 ; jc
            &[&[0x31, 0xC0]],                                  // xor eax, eax
            &[&[0x89, 0xD8], &[0x39, 0xD8]],                   // mov ; cmp
            &[&[0xFF, 0xC0], &[0x39, 0xD8]],                   // inc ; cmp
            &[&[0xD3, 0xE0], &[0x39, 0xD8]],                   // shl eax, cl ; cmp
        ];
        let live: &[&[&[u8]]] = &[
            &[&[0x74, 0x00]],                                  // jz
            &[&[0x83, 0xD0, 0x00]],                            // adc eax, 0
            &[&[0xFF, 0xC0], &[0x72, 0x00]],                   // inc (keeps CF) ; jc
            &[&[0xC3]],                                        // ret
            &[&[0x89, 0xD8], &[0xC3]],                         // mov ; ret
            &[&[0xE8, 0x00, 0x00, 0x00, 0x00]],                // call
            &[&[0xD3, 0xE0], &[0x74, 0x00]],                   // shl eax, cl (count may be 0) ; jz
            &[],                                               // end of the stream
        ];
        for (expected, cases) in [(true, dead), (false, live)] {
            for (n, tail) in cases.iter().enumerate() {
                let mut bytes = SHLX.to_vec();
                for part in tail.iter() {
                    bytes.extend_from_slice(part);
                }
                let insns = decode_sequence(&bytes);
                assert_eq!(insns[0].mnemonic(), Mnemonic::Shlx);
                assert_eq!(
                    arith_flags_dead_after(&insns, 0),
                    expected,
                    "case {n} (expected dead = {expected}): {tail:x?}"
                );
            }
        }
    }

    fn pext_reference(src: u64, mask: u64) -> u64 {
        let (mut out, mut bit) = (0u64, 1u64);
        for i in 0..64 {
            if mask >> i & 1 == 1 {
                if src >> i & 1 == 1 {
                    out |= bit;
                }
                bit <<= 1;
            }
        }
        out
    }

    fn pdep_reference(src: u64, mask: u64) -> u64 {
        let (mut out, mut k) = (0u64, 0);
        for i in 0..64 {
            if mask >> i & 1 == 1 {
                out |= (src >> k & 1) << i;
                k += 1;
            }
        }
        out
    }

    /// SHLX/SHRX/SARX/RORX/PEXT/PDEP through the real rewriter, once with the flags live
    /// afterwards (a JZ follows) and once with them dead (a CMP follows).
    #[test]
    fn native_exec_bmi_flag_neutral_lowerings_on_both_paths() {
        struct Case {
            name: &'static str,
            build: fn() -> Instruction,
            reference: fn(u64, u64) -> u64,
        }
        let cases = [
            Case {
                name: "shlx",
                build: || Instruction::with3(Code::VEX_Shlx_r64_rm64_r64, Register::R8, Register::RCX, Register::RDX).unwrap(),
                reference: |a, b| a << (b & 63),
            },
            Case {
                name: "shrx",
                build: || Instruction::with3(Code::VEX_Shrx_r64_rm64_r64, Register::R8, Register::RCX, Register::RDX).unwrap(),
                reference: |a, b| a >> (b & 63),
            },
            Case {
                name: "sarx",
                build: || Instruction::with3(Code::VEX_Sarx_r64_rm64_r64, Register::R8, Register::RCX, Register::RDX).unwrap(),
                reference: |a, b| ((a as i64) >> (b & 63)) as u64,
            },
            Case {
                name: "shlx32",
                build: || Instruction::with3(Code::VEX_Shlx_r32_rm32_r32, Register::R8D, Register::ECX, Register::EDX).unwrap(),
                reference: |a, b| ((a as u32) << (b & 31)) as u64,
            },
            Case {
                name: "rorx",
                build: || Instruction::with3(Code::VEX_Rorx_r64_rm64_imm8, Register::R8, Register::RCX, 13u32).unwrap(),
                reference: |a, _| a.rotate_right(13),
            },
            Case {
                name: "pext",
                build: || Instruction::with3(Code::VEX_Pext_r64_r64_rm64, Register::R8, Register::RCX, Register::RDX).unwrap(),
                reference: pext_reference,
            },
            Case {
                name: "pdep",
                build: || Instruction::with3(Code::VEX_Pdep_r64_r64_rm64, Register::R8, Register::RCX, Register::RDX).unwrap(),
                reference: pdep_reference,
            },
        ];
        let samples: [(u64, u64); 8] = [
            (0x0123_4567_89ab_cdef, 5),
            (0xffff_ffff_ffff_ffff, 63),
            (0x8000_0000_0000_0001, 64),
            (0xdead_beef_cafe_f00d, 0x0f0f_0f0f_0f0f_0f0f),
            (0x1234_5678_9abc_def0, 0x8000_0000_0000_0001),
            (0xaaaa_5555_aaaa_5555, 0),
            (0xfedc_ba98_7654_3210, u64::MAX),
            (0x0000_0000_ffff_0000, 0x00ff_ff00_00ff_ff00),
        ];
        for case in &cases {
            for flags_live in [false, true] {
                let ins = (case.build)();
                let mut results = Vec::new();
                unsafe {
                    run_jit(
                        |buf, rip| {
                            encode_into(buf, rip, &ins)?;
                            if flags_live {
                                // JZ to the next instruction reads ZF, so the flags stay live.
                                let target = *rip + 2;
                                let jz = Instruction::with_branch(Code::Je_rel8_64, target).unwrap();
                                encode_into(buf, rip, &jz)?;
                            } else {
                                emit!(buf, rip, Code::Cmp_r64_rm64, Register::R8, Register::R8);
                            }
                            emit!(buf, rip, Code::Mov_r64_rm64, Register::RAX, Register::R8);
                            emit0(buf, rip, Code::Retnq)
                        },
                        |code| {
                            let f: extern "C" fn(u64, u64) -> u64 = std::mem::transmute(code);
                            for &(a, b) in &samples {
                                results.push((a, b, f(a, b)));
                            }
                        },
                    );
                }
                for (a, b, got) in results {
                    assert_eq!(
                        got,
                        (case.reference)(a, b),
                        "{} (flags live = {flags_live}) a={a:#x} b={b:#x}",
                        case.name
                    );
                }
            }
        }
    }

    #[test]
    fn native_exec_f16c_ps2ph_lowering() {
        let bytes = [0xC4, 0xE3, 0x79, 0x1D, 0xF0, 0x03];
        let mut decoder = Decoder::with_ip(64, &bytes, 0x1000, DecoderOptions::NONE);
        let ins = decoder.decode();
        assert_eq!(ins.mnemonic(), Mnemonic::Vcvtps2ph);
        // F0 encodes ModRM.reg=XMM6 as source and ModRM.r/m=XMM0 as destination.
        assert_eq!(ins.op0_register(), Register::XMM0);
        assert_eq!(ins.op1_register(), Register::XMM6);

        let source = [1.0f32, -2.0, 1.5, 65504.0];
        let mut output = [0xA5u8; 16];
        unsafe {
            run_jit(
                |buf, rip| {
                    emit!(
                        buf,
                        rip,
                        Code::VEX_Vmovups_xmm_xmmm128,
                        Register::XMM6,
                        mem_base_disp(Register::RCX, 0)
                    );
                    encode_into(buf, rip, &ins)?;
                    emit!(
                        buf,
                        rip,
                        Code::VEX_Vmovups_xmmm128_xmm,
                        mem_base_disp(Register::RDX, 0),
                        Register::XMM0
                    );
                    emit0(buf, rip, Code::Retnq)
                },
                |code| {
                    let f: extern "C" fn(*const f32, *mut u8) = std::mem::transmute(code);
                    f(source.as_ptr(), output.as_mut_ptr());
                },
            );
        }

        let expected = [
            0x00, 0x3c, // 1.0
            0x00, 0xc0, // -2.0
            0x00, 0x3e, // 1.5
            0xff, 0x7b, // 65504.0
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(output, expected);
    }

    #[test]
    fn native_exec_f16c_ph2ps_lowering() {
        let bytes = [0xC4, 0xE2, 0x79, 0x13, 0xC1];
        let mut decoder = Decoder::with_ip(64, &bytes, 0x1000, DecoderOptions::NONE);
        let ins = decoder.decode();
        assert_eq!(ins.mnemonic(), Mnemonic::Vcvtph2ps);

        let source = [0x3c00u16, 0xc000, 0x3e00, 0x7c00, 0, 0, 0, 0];
        let mut output = [0.0f32; 4];
        unsafe {
            run_jit(
                |buf, rip| {
                    emit!(
                        buf,
                        rip,
                        Code::VEX_Vmovups_xmm_xmmm128,
                        Register::XMM1,
                        mem_base_disp(Register::RCX, 0)
                    );
                    encode_into(buf, rip, &ins)?;
                    emit!(
                        buf,
                        rip,
                        Code::VEX_Vmovups_xmmm128_xmm,
                        mem_base_disp(Register::RDX, 0),
                        Register::XMM0
                    );
                    emit0(buf, rip, Code::Retnq)
                },
                |code| {
                    let f: extern "C" fn(*const u16, *mut f32) = std::mem::transmute(code);
                    f(source.as_ptr(), output.as_mut_ptr());
                },
            );
        }

        assert_eq!(output[0].to_bits(), 1.0f32.to_bits());
        assert_eq!(output[1].to_bits(), (-2.0f32).to_bits());
        assert_eq!(output[2].to_bits(), 1.5f32.to_bits());
        assert_eq!(output[3], f32::INFINITY);
    }

    #[test]
    fn in_place_128_bit_broadcasts_lower_to_avx1() {
        for (bytes, expected) in [
            (&[0xC4, 0xE2, 0x79, 0x18, 0xC1][..], Mnemonic::Vpshufd),
            (&[0xC4, 0xE2, 0x79, 0x58, 0xC1][..], Mnemonic::Vpshufd),
            (&[0xC4, 0xE2, 0x79, 0x59, 0xC1][..], Mnemonic::Vmovddup),
        ] {
            let mut decoder = Decoder::with_ip(64, bytes, 0x1000, DecoderOptions::NONE);
            let original = decoder.decode();
            assert!(!original.is_invalid());
            let lowered = try_in_place_avx1(&original).expect("AVX1 equivalent");
            assert_eq!(lowered.mnemonic(), expected);

            let encoded = encode_fits(&lowered, original.ip(), original.len())
                .expect("same-length AVX1 encoding");
            let mut check = Decoder::with_ip(64, &encoded, original.ip(), DecoderOptions::NONE);
            let decoded = check.decode();
            assert!(!decoded.is_invalid());
            assert_eq!(decoded.mnemonic(), expected);
            assert!(!is_unsupported(&decoded, &IVY_CPU));
        }
    }

    #[test]
    fn native_exec_fma_and_broadcasts_and_ymm_preservation() {
        #[repr(align(32))]
        struct AlignedYmm([f32; 8]);
        let a = AlignedYmm([1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
        let b = AlignedYmm([2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
        let mut out_213 = AlignedYmm([0.0; 8]);
        let mut out_231 = AlignedYmm([0.0; 8]);
        let mut out_fnmsub = AlignedYmm([0.0; 8]);
        let mut out_fmaddsub = AlignedYmm([0.0; 8]);
        let mut out_fmsubadd = AlignedYmm([0.0; 8]);
        let mut out_scalar = AlignedYmm([0.0; 8]);
        let mut out_bcast_ss = AlignedYmm([0.0; 8]);
        let mut out_bcast_b = [0u8; 32];
        let mut out_bcast_w = [0u16; 16];
        let mut out_guard_ymm5 = [0u32; 8];

        #[repr(C)]
        struct Args {
            a: *const f32,
            b: *const f32,
            out_213: *mut f32,
            out_231: *mut f32,
            out_fnmsub: *mut f32,
            out_fmaddsub: *mut f32,
            out_fmsubadd: *mut f32,
            out_scalar: *mut f32,
            out_bcast_ss: *mut f32,
            out_bcast_b: *mut u8,
            out_bcast_w: *mut u16,
            out_guard: *mut u32,
            scalar_mem: f32,
            bcast_byte: u8,
            bcast_word: u16,
        }
        let mut args = Args {
            a: a.0.as_ptr(),
            b: b.0.as_ptr(),
            out_213: out_213.0.as_mut_ptr(),
            out_231: out_231.0.as_mut_ptr(),
            out_fnmsub: out_fnmsub.0.as_mut_ptr(),
            out_fmaddsub: out_fmaddsub.0.as_mut_ptr(),
            out_fmsubadd: out_fmsubadd.0.as_mut_ptr(),
            out_scalar: out_scalar.0.as_mut_ptr(),
            out_bcast_ss: out_bcast_ss.0.as_mut_ptr(),
            out_bcast_b: out_bcast_b.as_mut_ptr(),
            out_bcast_w: out_bcast_w.as_mut_ptr(),
            out_guard: out_guard_ymm5.as_mut_ptr(),
            scalar_mem: 10.5,
            bcast_byte: 0xAB,
            bcast_word: 0xBEEF,
        };

        unsafe {
            run_jit(
                |buf, rip| {
                    // rcx = &args
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::R8, mem_base_disp(Register::RCX, 0)); // a
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::R9, mem_base_disp(Register::RCX, 8)); // b
                    // Sentinel in YMM5 (must survive every translated instruction untouched!)
                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM5, mem_base_disp(Register::R8, 0));

                    // 1. Vfmadd213ps ymm0, ymm1, [r9] (fast path)
                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM0, mem_base_disp(Register::R8, 0));
                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM1, mem_base_disp(Register::R9, 0));
                    emit!(buf, rip, Code::VEX_Vfmadd213ps_ymm_ymm_ymmm256, Register::YMM0, Register::YMM1, mem_base_disp(Register::R8, 0));
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::RAX, mem_base_disp(Register::RCX, 16));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RAX, 0), Register::YMM0);

                    // 2. Vfmadd231ps ymm2, ymm0, ymm1 (scratch path; C == dst == YMM2)
                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM0, mem_base_disp(Register::R8, 0));
                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM2, mem_base_disp(Register::R8, 0));
                    emit!(buf, rip, Code::VEX_Vfmadd231ps_ymm_ymm_ymmm256, Register::YMM2, Register::YMM0, Register::YMM1);
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::RAX, mem_base_disp(Register::RCX, 24));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RAX, 0), Register::YMM2);

                    // 3. Vfnmsub213ps ymm0, ymm1, ymm2 -> -(a*b) - c
                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM2, mem_base_disp(Register::R8, 0));
                    emit!(buf, rip, Code::VEX_Vfnmsub213ps_ymm_ymm_ymmm256, Register::YMM0, Register::YMM1, Register::YMM2);
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::RAX, mem_base_disp(Register::RCX, 32));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RAX, 0), Register::YMM0);

                    // 4. Vfmaddsub231ps & Vfmsubadd231ps
                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM0, mem_base_disp(Register::R8, 0));
                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM2, mem_base_disp(Register::R8, 0));
                    emit!(buf, rip, Code::VEX_Vfmaddsub231ps_ymm_ymm_ymmm256, Register::YMM2, Register::YMM0, Register::YMM1);
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::RAX, mem_base_disp(Register::RCX, 40));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RAX, 0), Register::YMM2);

                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM2, mem_base_disp(Register::R8, 0));
                    emit!(buf, rip, Code::VEX_Vfmsubadd231ps_ymm_ymm_ymmm256, Register::YMM2, Register::YMM0, Register::YMM1);
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::RAX, mem_base_disp(Register::RCX, 48));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RAX, 0), Register::YMM2);

                    // 5. Vfnmadd231ss xmm0, xmm1, [rcx + 96] -> must preserve xmm0[127:32] and zero [255:128]!
                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM0, mem_base_disp(Register::R8, 0));
                    emit!(buf, rip, Code::VEX_Vfnmadd231ss_xmm_xmm_xmmm32, Register::XMM0, Register::XMM1, mem_base_disp(Register::RCX, 96));
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::RAX, mem_base_disp(Register::RCX, 56));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RAX, 0), Register::YMM0);

                    // 6. Vbroadcastss ymm0, xmm1 + Vpbroadcastb ymm3, [rcx+100] + Vpbroadcastw ymm4, [rcx+102]
                    emit!(buf, rip, Code::VEX_Vbroadcastss_ymm_xmm, Register::YMM0, Register::XMM1);
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::RAX, mem_base_disp(Register::RCX, 64));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RAX, 0), Register::YMM0);

                    emit!(buf, rip, Code::VEX_Vpbroadcastb_ymm_xmmm8, Register::YMM3, mem_base_disp(Register::RCX, 100));
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::RAX, mem_base_disp(Register::RCX, 72));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RAX, 0), Register::YMM3);

                    emit!(buf, rip, Code::VEX_Vpbroadcastw_ymm_xmmm16, Register::YMM4, mem_base_disp(Register::RCX, 102));
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::RAX, mem_base_disp(Register::RCX, 80));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RAX, 0), Register::YMM4);

                    // Save guard YMM5 before vzeroupper
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::RAX, mem_base_disp(Register::RCX, 88));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::RAX, 0), Register::YMM5);

                    emit0(buf, rip, Code::VEX_Vzeroupper)?;
                    emit0(buf, rip, Code::Retnq)?;
                    Ok(())
                },
                |entry| {
                    let f: extern "C" fn(*mut Args) = std::mem::transmute(entry);
                    f(&mut args);
                },
            );
        }

        // a*b + a = [3, 8, 15, 24, 35, 48, 63, 80]
        assert_eq!(out_213.0, [3.0, 8.0, 15.0, 24.0, 35.0, 48.0, 63.0, 80.0]);
        assert_eq!(out_231.0, [3.0, 8.0, 15.0, 24.0, 35.0, 48.0, 63.0, 80.0]);
        assert_eq!(out_fnmsub.0, [-3.0, -8.0, -15.0, -24.0, -35.0, -48.0, -63.0, -80.0]);
        // Vfmaddsub: even = a*b - a, odd = a*b + a
        assert_eq!(out_fmaddsub.0, [1.0, 8.0, 9.0, 24.0, 25.0, 48.0, 49.0, 80.0]);
        // Vfmsubadd: even = a*b + a, odd = a*b - a
        assert_eq!(out_fmsubadd.0, [3.0, 4.0, 15.0, 16.0, 35.0, 36.0, 63.0, 64.0]);
        // Scalar fnmadd231ss: lane0 = 1.0 - 2.0*10.5 = -20.0; lanes 1..3 preserved from a; lanes 4..7 zeroed!
        assert_eq!(out_scalar.0, [-20.0, 2.0, 3.0, 4.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(out_bcast_ss.0, [2.0; 8]);
        assert_eq!(out_bcast_b, [0xABu8; 32]);
        assert_eq!(out_bcast_w, [0xBEEFu16; 16]);
        let guard_f32: [f32; 8] = unsafe { std::mem::transmute(out_guard_ymm5) };
        assert_eq!(guard_f32, a.0);
    }

    #[test]
    fn native_exec_bmi_zcnt_and_exact_flags() {
        // Test Andn, Blsr, Blsi, Bextr, Bzhi, Lzcnt, Tzcnt, Shlx/Shrx/Sarx, Rorx, Mulx, Pext, Pdep
        // and verify exact (result, CF, ZF, SF, OF) flags!
        {
            fn eval_insn(
                emit_one: impl FnOnce(&mut Vec<u8>, &mut u64) -> Result<()>,
                rcx_in: u64,
                rdx_in: u64,
                r8_in: u64,
            ) -> (u64, u64) {
                // fn(rcx, rdx, r8, *mut flags_out) -> rax_out
                #[repr(C)]
                struct In { rcx: u64, rdx: u64, r8: u64 }
                let args = In { rcx: rcx_in, rdx: rdx_in, r8: r8_in };
                let mut flags_out = 0u64;
                let rax_out = unsafe {
                    run_jit(
                        |buf, rip| {
                            // Arg1 RCX = &In, Arg2 RDX = &flags_out
                            emit!(buf, rip, Code::Mov_r64_rm64, Register::R9, Register::RDX); // save &flags_out
                            emit!(buf, rip, Code::Mov_r64_rm64, Register::R8, mem_base_disp(Register::RCX, 16));
                            emit!(buf, rip, Code::Mov_r64_rm64, Register::RDX, mem_base_disp(Register::RCX, 8));
                            emit!(buf, rip, Code::Mov_r64_rm64, Register::RCX, mem_base_disp(Register::RCX, 0));
                            // Put sentinel arithmetic flags before executing test instruction
                            // Test sentinel: CMP 1, 0 -> CF=0, ZF=0, SF=0, OF=0, OR set CF via stc if needed.
                            emit_one(buf, rip)?;
                            emit0(buf, rip, Code::Pushfq)?;
                            emit!(buf, rip, Code::Pop_r64, Register::R10);
                            emit!(buf, rip, Code::Mov_rm64_r64, mem_base_disp(Register::R9, 0), Register::R10);
                            emit0(buf, rip, Code::Retnq)?;
                            Ok(())
                        },
                        |entry| {
                            let f: extern "C" fn(*const In, *mut u64) -> u64 = std::mem::transmute(entry);
                            f(&args, &mut flags_out)
                        },
                    )
                };
                (rax_out, flags_out)
            }

            // Lzcnt(0) -> 64, CF=1, ZF=0; Lzcnt(0x8000...) -> 0, CF=0, ZF=1
            let (r, f) = eval_insn(|b, p| Ok(emit!(b, p, Code::Lzcnt_r64_rm64, Register::RAX, Register::RCX)), 0, 0, 0);
            assert_eq!((r, f & 1 != 0, f & 0x40 != 0), (64, true, false));
            let (r, f) = eval_insn(|b, p| Ok(emit!(b, p, Code::Lzcnt_r64_rm64, Register::RAX, Register::RCX)), 1u64 << 63, 0, 0);
            assert_eq!((r, f & 1 != 0, f & 0x40 != 0), (0, false, true));
            let (r, f) = eval_insn(|b, p| Ok(emit!(b, p, Code::Lzcnt_r32_rm32, Register::EAX, Register::ECX)), 0, 0, 0);
            assert_eq!((r, f & 1 != 0, f & 0x40 != 0), (32, true, false));

            // Tzcnt(0) -> 64, CF=1, ZF=0; Tzcnt(1) -> 0, CF=0, ZF=1
            let (r, f) = eval_insn(|b, p| Ok(emit!(b, p, Code::Tzcnt_r64_rm64, Register::RAX, Register::RCX)), 0, 0, 0);
            assert_eq!((r, f & 1 != 0, f & 0x40 != 0), (64, true, false));
            let (r, f) = eval_insn(|b, p| Ok(emit!(b, p, Code::Tzcnt_r64_rm64, Register::RAX, Register::RCX)), 1, 0, 0);
            assert_eq!((r, f & 1 != 0, f & 0x40 != 0), (0, false, true));

            // Blsr(0) -> 0, CF=1, ZF=1; Blsr(0x8) -> 0, CF=0, ZF=1; Blsr(0xA) -> 0x8, CF=0, ZF=0
            let (r, f) = eval_insn(|b, p| Ok(emit!(b, p, Code::VEX_Blsr_r64_rm64, Register::RAX, Register::RCX)), 0, 0, 0);
            assert_eq!((r, f & 1 != 0, f & 0x40 != 0), (0, true, true));
            let (r, f) = eval_insn(|b, p| Ok(emit!(b, p, Code::VEX_Blsr_r64_rm64, Register::RAX, Register::RCX)), 8, 0, 0);
            assert_eq!((r, f & 1 != 0, f & 0x40 != 0), (0, false, true));
            let (r, f) = eval_insn(|b, p| Ok(emit!(b, p, Code::VEX_Blsr_r64_rm64, Register::RAX, Register::RCX)), 0xA, 0, 0);
            assert_eq!((r, f & 1 != 0, f & 0x40 != 0), (0x8, false, false));

            // Blsi(0) -> 0, CF=0, ZF=1; Blsi(0xC) -> 4, CF=1, ZF=0
            let (r, f) = eval_insn(|b, p| Ok(emit!(b, p, Code::VEX_Blsi_r32_rm32, Register::EAX, Register::ECX)), 0, 0, 0);
            assert_eq!((r, f & 1 != 0, f & 0x40 != 0), (0, false, true));
            let (r, f) = eval_insn(|b, p| Ok(emit!(b, p, Code::VEX_Blsi_r32_rm32, Register::EAX, Register::ECX)), 0xC, 0, 0);
            assert_eq!((r, f & 1 != 0, f & 0x40 != 0), (4, true, false));

            // Bextr(0x12345678, start=8, len=16 -> 0x0408) -> 0x3456, ZF=0, CF=0
            let (r, f) = eval_insn(
                |b, p| Ok(emit!(b, p, Code::VEX_Bextr_r32_rm32_r32, Register::EAX, Register::ECX, Register::EDX)),
                0x12345678,
                0x1008,
                0,
            );
            assert_eq!((r, f & 1 != 0, f & 0x40 != 0), (0x3456, false, false));
            // Bextr with start=40 on 32-bit -> 0, ZF=1
            let (r, f) = eval_insn(
                |b, p| Ok(emit!(b, p, Code::VEX_Bextr_r32_rm32_r32, Register::EAX, Register::ECX, Register::EDX)),
                0xFFFF_FFFF,
                0x0828,
                0,
            );
            assert_eq!((r, f & 0x40 != 0), (0, true));

            // Bzhi(0xFFFF_FFFF, idx=12) -> 0xFFF, CF=0; Bzhi(val, idx=32 on 32b) -> val, CF=1
            let (r, f) = eval_insn(
                |b, p| Ok(emit!(b, p, Code::VEX_Bzhi_r32_rm32_r32, Register::EAX, Register::ECX, Register::EDX)),
                0xFFFF_FFFF,
                12,
                0,
            );
            assert_eq!((r, f & 1 != 0, f & 0x40 != 0), (0xFFF, false, false));
            let (r, f) = eval_insn(
                |b, p| Ok(emit!(b, p, Code::VEX_Bzhi_r32_rm32_r32, Register::EAX, Register::ECX, Register::EDX)),
                0xDEAD_BEEF,
                32,
                0,
            );
            assert_eq!((r, f & 1 != 0), (0xDEAD_BEEF, true));

            // Shlx/Sarx preserving CF=1 before call!
            let (r, f) = eval_insn(
                |b, p| {
                    emit0(b, p, Code::Stc)?;
                    Ok(emit!(b, p, Code::VEX_Sarx_r32_rm32_r32, Register::EAX, Register::ECX, Register::EDX))
                },
                (-16i32) as u32 as u64,
                2,
                0,
            );
            assert_eq!((r, f & 1 != 0), ((-4i32) as u32 as u64, true));

            // Mulx(RDX = 0x8000_0000_0000_0001, RCX = 2) -> hi in R8 = 1, lo in RAX = 2 (also preserves CF=1!)
            let (r, f) = eval_insn(
                |b, p| {
                    emit0(b, p, Code::Stc)?;
                    emit!(b, p, Code::VEX_Mulx_r64_r64_rm64, Register::R8, Register::RAX, Register::RCX);
                    // Pack RAX | (R8 << 16) just to verify both lo & hi!
                    emit0(b, p, Code::Pushfq)?;
                    emit!(b, p, Code::Shl_rm64_imm8, Register::R8, 16u32);
                    emit!(b, p, Code::Or_r64_rm64, Register::RAX, Register::R8);
                    emit0(b, p, Code::Popfq)?;
                    Ok(())
                },
                2,
                0x8000_0000_0000_0001,
                0,
            );
            assert_eq!((r, f & 1 != 0), (0x1_0002, true));

            // Pext & Pdep (preserving CF=1)
            let (r, f) = eval_insn(
                |b, p| {
                    emit0(b, p, Code::Stc)?;
                    Ok(emit!(b, p, Code::VEX_Pext_r64_r64_rm64, Register::RAX, Register::RCX, Register::RDX))
                },
                0b1011_0100_1101,
                0b1111_0000_1010,
                0,
            );
            assert_eq!((r, f & 1 != 0), (0b1011_10, true));
            let (r, f) = eval_insn(
                |b, p| {
                    emit0(b, p, Code::Stc)?;
                    Ok(emit!(b, p, Code::VEX_Pdep_r64_r64_rm64, Register::RAX, Register::RCX, Register::RDX))
                },
                0b1011_10,
                0b1111_0000_1010,
                0,
            );
            assert_eq!((r, f & 1 != 0), (0b1011_0000_1000, true));

            // Regression: dst == RCX for Shrx, Bextr, Bzhi, Pext (must not clobber CL/ECX).
            let (r, f) = eval_insn(
                |b, p| {
                    emit0(b, p, Code::Stc)?;
                    emit!(b, p, Code::VEX_Shrx_r64_rm64_r64, Register::RCX, Register::RCX, Register::RDX);
                    emit!(b, p, Code::Mov_r64_rm64, Register::RAX, Register::RCX);
                    Ok(())
                },
                0x1234_5678_9ABC_DEF0,
                16,
                0,
            );
            assert_eq!((r, f & 1 != 0), (0x0000_1234_5678_9ABC, true));

            let (r, f) = eval_insn(
                |b, p| {
                    emit!(b, p, Code::VEX_Bextr_r32_rm32_r32, Register::ECX, Register::ECX, Register::EDX);
                    emit!(b, p, Code::Mov_r32_rm32, Register::EAX, Register::ECX);
                    Ok(())
                },
                0xABCD_EF12,
                0x0808,
                0,
            );
            assert_eq!((r, f & 0x40 != 0), (0xEF, false));

            let (r, f) = eval_insn(
                |b, p| {
                    emit!(b, p, Code::VEX_Bzhi_r32_rm32_r32, Register::ECX, Register::ECX, Register::EDX);
                    emit!(b, p, Code::Mov_r32_rm32, Register::EAX, Register::ECX);
                    Ok(())
                },
                0xFFFF_FFFF,
                12,
                0,
            );
            assert_eq!((r, f & 1 != 0), (0xFFF, false));

            let (r, _) = eval_insn(
                |b, p| {
                    emit!(b, p, Code::VEX_Pext_r64_r64_rm64, Register::RCX, Register::RCX, Register::RDX);
                    emit!(b, p, Code::Mov_r64_rm64, Register::RAX, Register::RCX);
                    Ok(())
                },
                0b1011_0100_1101,
                0b1111_0000_1010,
                0,
            );
            assert_eq!(r, 0b1011_10);
        }
    }

    #[test]
    fn native_exec_avx2_int_permutes_varshifts_and_fusion() {
        #[repr(align(32))]
        struct YmmU32([u32; 8]);
        let src_a = YmmU32([10, 20, 30, 40, 50, 60, 70, 80]);
        let src_b = YmmU32([1, 2, 3, 4, 5, 6, 7, 8]);
        let perm_idx = YmmU32([7, 6, 5, 4, 3, 2, 1, 0]);
        let var_cnt = YmmU32([1, 2, 3, 4, 31, 32, 0, 100]);

        let mut out_add = YmmU32([0; 8]);
        let mut out_shl_xmm = YmmU32([0; 8]);
        let mut out_ext_bq = [0i64; 4];
        let mut out_permq = [0u64; 4];
        let mut out_permd = YmmU32([0; 8]);
        let mut out_var_shl = YmmU32([0; 8]);
        let mut out_var_sar = YmmU32([0; 8]);
        let mut out_fused_rip = YmmU32([0; 8]);

        #[repr(C)]
        struct Args {
            a: *const u32,
            b: *const u32,
            perm_idx: *const u32,
            var_cnt: *const u32,
            out_add: *mut u32,
            out_shl_xmm: *mut u32,
            out_ext_bq: *mut i64,
            out_permq: *mut u64,
            out_permd: *mut u32,
            out_var_shl: *mut u32,
            out_var_sar: *mut u32,
            out_fused_rip: *mut u32,
            shift_cnt: [u64; 2],
            bytes4: [i8; 4],
            movmsk_res: u32,
        }
        let mut args = Args {
            a: src_a.0.as_ptr(),
            b: src_b.0.as_ptr(),
            perm_idx: perm_idx.0.as_ptr(),
            var_cnt: var_cnt.0.as_ptr(),
            out_add: out_add.0.as_mut_ptr(),
            out_shl_xmm: out_shl_xmm.0.as_mut_ptr(),
            out_ext_bq: out_ext_bq.as_mut_ptr(),
            out_permq: out_permq.as_mut_ptr(),
            out_permd: out_permd.0.as_mut_ptr(),
            out_var_shl: out_var_shl.0.as_mut_ptr(),
            out_var_sar: out_var_sar.0.as_mut_ptr(),
            out_fused_rip: out_fused_rip.0.as_mut_ptr(),
            shift_cnt: [2, 99], // MUST use ONLY low 64-bit value 2 on BOTH lanes of YMM!
            bytes4: [-1, 2, -128, 127],
            movmsk_res: 0,
        };

        let fused_mov_holder = unsafe {
            run_jit(
                |buf, rip| {
                    let rip_target = *rip + 2048;
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::R8, mem_base_disp(Register::RCX, 0));
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::R9, mem_base_disp(Register::RCX, 8));

                    // 1. 4-byte `vpaddd ymm0, ymm0, ymm1` fused FORWARD with RIP-rel `add eax, [RIP_CONSTANT]`!
                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM0, mem_base_disp(Register::R8, 0));
                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM1, mem_base_disp(Register::R9, 0));
                    emit!(buf, rip, Code::VEX_Vpaddd_ymm_ymm_ymmm256, Register::YMM0, Register::YMM0, Register::YMM1);
                    emit!(buf, rip, Code::Mov_r32_rm32, Register::EAX, MemoryOperand::new(Register::RIP, Register::None, 1, rip_target as i64, 4, false, Register::None));
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::R10, mem_base_disp(Register::RCX, 32));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::R10, 0), Register::YMM0);
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::R10, mem_base_disp(Register::RCX, 88));
                    emit!(buf, rip, Code::Mov_rm32_r32, mem_base_disp(Register::R10, 0), Register::EAX);

                    // 2. Vpslld ymm0, ymm0, xmm2 (same count on BOTH lanes!)
                    emit!(buf, rip, Code::VEX_Vmovups_xmm_xmmm128, Register::XMM2, mem_base_disp(Register::RCX, 96));
                    emit!(buf, rip, Code::VEX_Vpslld_ymm_ymm_xmmm128, Register::YMM0, Register::YMM0, Register::XMM2);
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::R10, mem_base_disp(Register::RCX, 40));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::R10, 0), Register::YMM0);

                    // 3. Vpmovsxbq ymm0, [rcx + 112]
                    emit!(buf, rip, Code::VEX_Vpmovsxbq_ymm_xmmm32, Register::YMM0, mem_base_disp(Register::RCX, 112));
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::R10, mem_base_disp(Register::RCX, 48));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::R10, 0), Register::YMM0);

                    // 4. Vpmovmskb r10d, ymm0 (from signs of [-1, 2, -128, 127] as i64 -> q0<0 (bytes 0..7=0xFF), q1>0, q2<0 (bytes 16..23=0xFF), q3>0 -> 0x00FF_00FF!)
                    emit!(buf, rip, Code::VEX_Vpmovmskb_r32_ymm, Register::R10D, Register::YMM0);
                    emit!(buf, rip, Code::Mov_rm32_r32, mem_base_disp(Register::RCX, 116), Register::R10D);

                    // 5. Vpermq ymm0, [r8], 0b00_01_11_10 (q3=[70,80], q1=[30,40], ... select=[2,3,1,0])
                    emit!(buf, rip, Code::VEX_Vpermq_ymm_ymmm256_imm8, Register::YMM0, mem_base_disp(Register::R8, 0), 0x1Eu32);
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::R10, mem_base_disp(Register::RCX, 56));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::R10, 0), Register::YMM0);

                    // 6. Vpermd ymm0, ymm1(perm_idx), [r8]
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::R10, mem_base_disp(Register::RCX, 16));
                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM1, mem_base_disp(Register::R10, 0));
                    emit!(buf, rip, Code::VEX_Vpermd_ymm_ymm_ymmm256, Register::YMM0, Register::YMM1, mem_base_disp(Register::R8, 0));
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::R10, mem_base_disp(Register::RCX, 64));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::R10, 0), Register::YMM0);

                    // 7. Vpsllvd & Vpsravd
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::R10, mem_base_disp(Register::RCX, 24)); // var_cnt
                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM2, mem_base_disp(Register::R10, 0));
                    emit!(buf, rip, Code::VEX_Vmovups_ymm_ymmm256, Register::YMM0, mem_base_disp(Register::R9, 0));
                    emit!(buf, rip, Code::VEX_Vpsllvd_ymm_ymm_ymmm256, Register::YMM0, Register::YMM0, Register::YMM2);
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::R10, mem_base_disp(Register::RCX, 72));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::R10, 0), Register::YMM0);

                    emit!(buf, rip, Code::VEX_Vpcmpeqd_xmm_xmm_xmmm128, Register::XMM0, Register::XMM0, Register::XMM0);
                    emit!(buf, rip, Code::VEX_Vinsertf128_ymm_ymm_xmmm128_imm8, Register::YMM0, Register::YMM0, Register::XMM0, 1u32);
                    // ymm0 = all -1 (0xFFFF_FFFF); arithmetic shift by var_cnt should stay all -1!
                    emit!(buf, rip, Code::VEX_Vpsravd_ymm_ymm_ymmm256, Register::YMM0, Register::YMM0, Register::YMM2);
                    emit!(buf, rip, Code::Mov_r64_rm64, Register::R10, mem_base_disp(Register::RCX, 80));
                    emit!(buf, rip, Code::VEX_Vmovups_ymmm256_ymm, mem_base_disp(Register::R10, 0), Register::YMM0);

                    emit0(buf, rip, Code::VEX_Vzeroupper)?;
                    emit0(buf, rip, Code::Retnq)?;
                    Ok(())
                },
                |entry| {
                    let f: extern "C" fn(*mut Args) = std::mem::transmute(entry);
                    f(&mut args);
                },
            );
            args.movmsk_res
        };

        assert_eq!(out_add.0, [11, 22, 33, 44, 55, 66, 77, 88]);
        assert_eq!(out_fused_rip.0[0], 0x1234_5678);
        assert_eq!(out_shl_xmm.0, [44, 88, 132, 176, 220, 264, 308, 352]);
        assert_eq!(out_ext_bq, [-1i64, 2, -128, 127]);
        assert_eq!(fused_mov_holder, 0x00FF_00FF);
        // Permq 0x1E = sel [2, 3, 1, 0] -> qwords [2, 3, 1, 0]
        let expected_q: [u64; 4] = [
            u64::from(src_a.0[4]) | (u64::from(src_a.0[5]) << 32),
            u64::from(src_a.0[6]) | (u64::from(src_a.0[7]) << 32),
            u64::from(src_a.0[2]) | (u64::from(src_a.0[3]) << 32),
            u64::from(src_a.0[0]) | (u64::from(src_a.0[1]) << 32),
        ];
        assert_eq!(out_permq, expected_q);
        assert_eq!(out_permd.0, [80, 70, 60, 50, 40, 30, 20, 10]);
        assert_eq!(out_var_shl.0, [1 << 1, 2 << 2, 3 << 3, 4 << 4, 5 << 31, 0, 7, 0]);
        assert_eq!(out_var_sar.0, [u32::MAX; 8]);
    }

    #[test]
    #[ignore]
    fn verify_all_title_images_plan_and_decode() {
        let dir = std::env::var("LARP_IMAGES_DIR").expect("set LARP_IMAGES_DIR to the larp cache\\images folder");
        let files = [
            "larp-image-b99f876b74d4a77f.dll",
            "larp-image-2d3fbea0ca5034e7.dll",
            "larp-image-f2a1938cf34f2ba6.dll",
            "larp-image-45d7eba75627fecc.dll",
            "larp-image-cb71456919aada87.dll",
        ];
        for name in files {
            let started = std::time::Instant::now();
            let path = std::path::Path::new(&dir).join(name);
            let data = std::fs::read(&path).expect("read image");
            let info = ImageInfo::parse(&data).expect("parse pe");
            let mut branch_targets: HashSet<u64> = HashSet::new();
            let mut exec_secs_data: Vec<(u64, &[u8], Vec<Instruction>)> = Vec::new();
            let fake_base: u64 = 0x1_4000_0000;

            for sec in &info.sections {
                if sec.characteristics & SCN_MEM_EXECUTE == 0 || sec.file_size == 0 {
                    continue;
                }
                let start = sec.file_offset as usize;
                let end = start + (sec.file_size.min(sec.virtual_size) as usize);
                if end > data.len() {
                    continue;
                }
                let sec_va = fake_base + sec.rva as u64;
                let sec_slice = &data[start..end];
                let mut dec = Decoder::with_ip(64, sec_slice, sec_va, DecoderOptions::NONE);
                let mut vec_i = Vec::with_capacity((end - start) / 4);
                while dec.can_decode() {
                    let ins = dec.decode();
                    if !ins.is_invalid() {
                        let t = ins.near_branch_target();
                        if t != 0 {
                            branch_targets.insert(t);
                        }
                    }
                    vec_i.push(ins);
                }
                exec_secs_data.push((sec_va, sec_slice, vec_i));
            }

            let mut total = 0usize;
            let mut in_place = 0usize;
            let mut trampolines = 0usize;
            let mut fused_fwd = 0usize;
            let mut fused_bwd = 0usize;
            let mut short_islands = 0usize;
            let mut ud2 = 0usize;
            let mut unhandled: BTreeMap<String, usize> = BTreeMap::new();
            let mut ud2_kinds: BTreeMap<String, usize> = BTreeMap::new();
            let mut cur_slab_rip = fake_base + u64::from(info.size_of_image) + 0x10000;
            let mut slab_bytes = 0usize;

            enum TestItem {
                InPlace { va: u64 },
                Trampoline { return_va: u64, insns: Vec<Instruction> },
                ShortIsland { ins: Instruction, return_va: u64 },
            }

            for (sec_va, sec_slice, insns) in &exec_secs_data {
                let mut consumed = vec![false; insns.len()];
                let mut claimed_caves: HashSet<u64> = HashSet::new();
                let mut items: Vec<TestItem> = Vec::new();
                let mut i = 0;
                while i < insns.len() {
                    let ins = &insns[i];
                    if ins.is_invalid() || !is_unsupported(ins, &IVY_CPU) {
                        i += 1;
                        continue;
                    }
                    total += 1;
                    if matches!(
                        ins.mnemonic(),
                        Mnemonic::Clwb | Mnemonic::Monitorx | Mnemonic::Mwaitx
                    ) {
                        consumed[i] = true;
                        in_place += 1;
                        items.push(TestItem::InPlace { va: ins.ip() });
                        i += 1;
                        continue;
                    }
                    if let Some(rep) = try_in_place_avx1(ins)
                        && let Some(bytes) = encode_fits(&rep, ins.ip(), ins.len())
                    {
                        let mut redec = Decoder::with_ip(64, &bytes, ins.ip(), DecoderOptions::NONE);
                        let check = redec.decode();
                        assert!(!check.is_invalid() && !is_unsupported(&check, &IVY_CPU), "bad in_place {:?} -> {:?}", ins.mnemonic(), check.mnemonic());
                        consumed[i] = true;
                        in_place += 1;
                        items.push(TestItem::InPlace { va: ins.ip() });
                        i += 1;
                        continue;
                    }
                    if ins.len() >= 5 && can_translate(ins) {
                        consumed[i] = true;
                        let mut chain = vec![*ins];
                        let end_idx = coalesce_trampoline_tail(
                            insns,
                            i,
                            &mut consumed,
                            &branch_targets,
                            &IVY_CPU,
                            &mut chain,
                            &mut total,
                        );
                        trampolines += 1;
                        items.push(TestItem::Trampoline {
                            return_va: insns[end_idx].next_ip(),
                            insns: chain,
                        });
                        i = end_idx + 1;
                        continue;
                    }
                    if can_translate(ins)
                        && let Some(next_ins) = insns.get(i + 1)
                        && !consumed[i + 1]
                        && !next_ins.is_invalid()
                        && next_ins.ip() == ins.next_ip()
                        && !branch_targets.contains(&next_ins.ip())
                        && can_fuse_neighbor(next_ins, &IVY_CPU)
                        && ins.len() + next_ins.len() >= 5
                    {
                        let p2 = if is_unsupported(next_ins, &IVY_CPU) {
                            total += 1;
                            try_in_place_avx1(next_ins).unwrap_or(*next_ins)
                        } else {
                            *next_ins
                        };
                        consumed[i] = true;
                        consumed[i + 1] = true;
                        let mut pair = vec![*ins, p2];
                        let end_idx = if next_ins.flow_control() == FlowControl::Next {
                            coalesce_trampoline_tail(
                                insns,
                                i + 1,
                                &mut consumed,
                                &branch_targets,
                                &IVY_CPU,
                                &mut pair,
                                &mut total,
                            )
                        } else {
                            i + 1
                        };
                        trampolines += 1;
                        fused_fwd += 1;
                        items.push(TestItem::Trampoline {
                            return_va: insns[end_idx].next_ip(),
                            insns: pair,
                        });
                        i = end_idx + 1;
                        continue;
                    }
                    if can_translate(ins) && i > 0 && !branch_targets.contains(&ins.ip()) {
                        let prev_ins = &insns[i - 1];
                        if !consumed[i - 1]
                            && !prev_ins.is_invalid()
                            && prev_ins.next_ip() == ins.ip()
                            && can_fuse_backward_neighbor(prev_ins, &IVY_CPU)
                            && prev_ins.len() + ins.len() >= 5
                        {
                            consumed[i - 1] = true;
                            consumed[i] = true;
                            trampolines += 1;
                            fused_bwd += 1;
                            items.push(TestItem::Trampoline {
                                return_va: ins.next_ip(),
                                insns: vec![*prev_ins, *ins],
                            });
                            i += 1;
                            continue;
                        }
                        if let Some(TestItem::Trampoline {
                            return_va,
                            insns: prev_insns,
                        }) = items.last_mut()
                            && *return_va == ins.ip()
                            && prev_insns
                                .last()
                                .is_some_and(|last| last.flow_control() == FlowControl::Next)
                        {
                            consumed[i] = true;
                            *return_va = ins.next_ip();
                            prev_insns.push(*ins);
                            fused_bwd += 1;
                            i += 1;
                            continue;
                        }
                        if consumed[i - 1]
                            && !prev_ins.is_invalid()
                            && prev_ins.next_ip() == ins.ip()
                            && prev_ins.len() + ins.len() >= 5
                            && matches!(items.last(), Some(TestItem::InPlace { va }) if *va == prev_ins.ip())
                        {
                            let absorbed = if let Some(rep) = try_in_place_avx1(prev_ins) {
                                Some(vec![rep, *ins])
                            } else if matches!(prev_ins.mnemonic(), Mnemonic::Clwb | Mnemonic::Monitorx) {
                                Some(vec![*ins])
                            } else if prev_ins.mnemonic() == Mnemonic::Mwaitx {
                                Some(vec![Instruction::with(Code::Pause), *ins])
                            } else {
                                None
                            };
                            if let Some(fused_insns) = absorbed {
                                items.pop();
                                in_place -= 1;
                                consumed[i] = true;
                                trampolines += 1;
                                fused_bwd += 1;
                                items.push(TestItem::Trampoline {
                                    return_va: ins.next_ip(),
                                    insns: fused_insns,
                                });
                                i += 1;
                                continue;
                            }
                        }
                    }
                    if can_translate(ins)
                        && ins.len() >= 2
                        && find_cc_cave(*sec_va, sec_slice, ins.ip(), &branch_targets, &mut claimed_caves).is_some()
                    {
                        consumed[i] = true;
                        trampolines += 1;
                        short_islands += 1;
                        items.push(TestItem::ShortIsland {
                            ins: *ins,
                            return_va: ins.next_ip(),
                        });
                        i += 1;
                        continue;
                    }
                    if !can_translate(ins) {
                        *unhandled.entry(format!("{:?}", ins.mnemonic())).or_default() += 1;
                    }
                    *ud2_kinds.entry(format!("{:?}", ins.mnemonic())).or_default() += 1;
                    println!(
                        "  [ud2] {name} rva={:#x} len={} {:?} (prev={:?} bt_self={} next={:?} bt_next={})",
                        ins.ip() - fake_base,
                        ins.len(),
                        ins.mnemonic(),
                        i.checked_sub(1).and_then(|j| insns.get(j)).map(|x| (x.mnemonic(), x.len(), consumed[i - 1])),
                        branch_targets.contains(&ins.ip()),
                        insns.get(i + 1).map(|x| (x.mnemonic(), x.len(), x.flow_control())),
                        insns.get(i + 1).is_some_and(|x| branch_targets.contains(&x.ip())),
                    );
                    consumed[i] = true;
                    ud2 += 1;
                    i += 1;
                }

                for item in items {
                    let (pair, return_va) = match item {
                        TestItem::InPlace { .. } => continue,
                        TestItem::Trampoline { return_va, insns } => (insns, return_va),
                        TestItem::ShortIsland { ins, return_va } => (vec![ins], return_va),
                    };
                    let start_rip = cur_slab_rip;
                    let mut buf = Vec::with_capacity(96);
                    let mut cur = start_rip;
                    let mut ends_control_flow = false;
                    for (idx, step) in pair.iter().enumerate() {
                        if is_unsupported(step, &IVY_CPU) {
                            if let Some(rep) = try_in_place_avx1(step) {
                                emit_relocated_ins(&mut buf, &mut cur, &rep, 0).expect("emit in_place in tramp");
                            } else {
                                emit_translated_ins(&mut buf, &mut cur, step).expect("emit translated");
                            }
                        } else {
                            let widened = widen_branch_for_trampoline(step).expect("widen neighbor");
                            emit_relocated_ins(&mut buf, &mut cur, &widened, 0).expect("emit relocated neighbor");
                            if idx + 1 == pair.len()
                                && matches!(
                                    widened.flow_control(),
                                    FlowControl::Return | FlowControl::UnconditionalBranch
                                )
                            {
                                ends_control_flow = true;
                            }
                        }
                    }
                    if !ends_control_flow {
                        emit_jmp_abs(&mut buf, &mut cur, return_va).expect("emit jmp back");
                    }
                    let mut redec = Decoder::with_ip(64, &buf, start_rip, DecoderOptions::NONE);
                    while redec.can_decode() {
                        let c = redec.decode();
                        assert!(!c.is_invalid(), "invalid emitted insn in trampoline");
                        assert!(!is_unsupported(&c, &IVY_CPU), "emitted unsupported {:?}", c.mnemonic());
                    }
                    slab_bytes += buf.len();
                    cur_slab_rip += buf.len() as u64;
                }
            }

            println!(
                "{name}: total={total} in_place={in_place} tramp={trampolines} (fwd={fused_fwd}, bwd={fused_bwd}, islands={short_islands}) ud2={ud2} ({ud2_kinds:?}) unhandled={unhandled:?} slab={} KiB in {} ms",
                slab_bytes >> 10,
                started.elapsed().as_millis()
            );
            assert!(unhandled.is_empty(), "unhandled mnemonics in {name}: {unhandled:?}");
        }
    }
}



