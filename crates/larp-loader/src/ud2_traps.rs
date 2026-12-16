//! Fallback software emulation for rare short (< 5 byte) rewritten
//! instructions replaced with `ud2` (`0F 0B`) when neither forward nor backward
//! fusion into a 5-byte `jmp rel32` slot is possible.

use iced_x86::{CpuidFeature, Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};
use std::collections::HashMap;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, GetXStateFeaturesMask, LocateXStateFeature, M128A, SetXStateFeaturesMask,
};

const XSTATE_AVX: u32 = 2;
const XSTATE_MASK_AVX: u64 = 1 << XSTATE_AVX;

static HAS_TRAPS: AtomicBool = AtomicBool::new(false);
static TRAPS: RwLock<Option<HashMap<u64, Instruction>>> = RwLock::new(None);

/// Fast check used by [`crate::console_insn::emulate`] before touching any lock.
pub(crate) fn has_traps() -> bool {
    HAS_TRAPS.load(Ordering::Acquire)
}

/// Registers original instructions replaced with `ud2` at their virtual address
/// (`ins.ip()`). Can be called multiple times (e.g. executable + late DLLs).
pub fn register_ud2_traps(entries: impl IntoIterator<Item = Instruction>) {
    let mut guard = TRAPS.write().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    let mut added = false;
    for ins in entries {
        map.insert(ins.ip(), ins);
        added = true;
    }
    if added {
        HAS_TRAPS.store(true, Ordering::Release);
    }
}

/// Last-resort #UD fallback for an unsupported instruction that escaped
/// the image rewriter (for example, code in a late-generated executable page).
/// Only F16C and AVX2 instructions are attempted here; every other illegal
/// instruction is left to the normal exception path.
///
/// # Safety
/// `ctx` must be the faulting thread's valid exception context.
#[cfg(windows)]
pub(crate) unsafe fn emulate_faulting(ctx: &mut CONTEXT) -> bool {
    let rip = ctx.Rip;
    let room = (0x1000 - (rip & 0xfff)).min(15) as usize;
    if room == 0 { return false; }
    let mut bytes = [0u8; 15];
    // SAFETY: the processor fetched the faulting instruction from this page;
    // do not read across its boundary while decoding the fallback instruction.
    unsafe { std::ptr::copy_nonoverlapping(rip as *const u8, bytes.as_mut_ptr(), room) };
    let mut decoder = Decoder::with_ip(64, &bytes[..room], rip, DecoderOptions::NONE);
    let ins = decoder.decode();
    if ins.is_invalid() || ins.len() == 0 || ins.ip() != rip { return false; }
    let unsupported_vector = ins.cpuid_features().iter().any(|&feature| {
        matches!(feature, CpuidFeature::F16C | CpuidFeature::AVX2)
    });
    let known_scalar = matches!(ins.mnemonic(), Mnemonic::Lzcnt | Mnemonic::Tzcnt | Mnemonic::Movbe);
    if !unsupported_vector && !known_scalar { return false; }
    // SAFETY: forwarded from the exception handler.
    if !unsafe { apply(ctx, &ins) } { return false; }
    ctx.Rip = ins.next_ip();
    static FALLBACK_HITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = FALLBACK_HITS.fetch_add(1, Ordering::Relaxed) + 1;
    if n == 1 || n.is_multiple_of(10_000) {
        tracing::warn!(hits=n, rip=format_args!("{rip:#x}"), mnemonic=?ins.mnemonic(),
            "ivy_bridge recovered an unrewritten illegal CPU instruction");
    }
    true
}

/// Emulates a registered `ud2` trap at `ctx.Rip` on Windows.
///
/// # Safety
/// `ctx` must be a valid exception `CONTEXT` from the vectored exception
/// handler for the currently faulting thread.
#[cfg(windows)]
pub(crate) unsafe fn emulate(ctx: &mut CONTEXT) -> bool {
    let rip = ctx.Rip;
    let ins = {
        let guard = TRAPS.read().unwrap_or_else(|e| e.into_inner());
        let Some(map) = guard.as_ref() else {
            return false;
        };
        let Some(&ins) = map.get(&rip) else {
            return false;
        };
        ins
    };
    // SAFETY: forwarded from caller.
    if unsafe { apply(ctx, &ins) } {
        static HITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = HITS.fetch_add(1, Ordering::Relaxed) + 1;
        if n == 1 || n.is_multiple_of(10_000) {
            tracing::info!(
                hits = n,
                rip = format_args!("{rip:#x}"),
                mnemonic = ?ins.mnemonic(),
                "ivy_bridge ud2 trap emulated"
            );
        }
        ctx.Rip = ins.next_ip();
        true
    } else {
        false
    }
}

#[cfg(windows)]
unsafe fn apply(ctx: &mut CONTEXT, ins: &Instruction) -> bool {
    // Keep the Sandy Bridge-specific F16C fallback outside the main match.
    // The upstream base already has a generic F16C match arm; placing this
    // first avoids duplicate match arms when this branch is merged.
    if matches!(ins.mnemonic(), Mnemonic::Vcvtph2ps | Mnemonic::Vcvtps2ph) {
        return match ins.mnemonic() {
            Mnemonic::Vcvtph2ps => unsafe { emulate_vcvtph2ps(ctx, ins) },
            Mnemonic::Vcvtps2ph => unsafe { emulate_vcvtps2ph(ctx, ins) },
            _ => false,
        };
    }
    match ins.mnemonic() {
        Mnemonic::Lzcnt => emulate_zcnt(ctx, ins, true),
        Mnemonic::Tzcnt => emulate_zcnt(ctx, ins, false),
        Mnemonic::Movbe => unsafe { emulate_movbe(ctx, ins) },
        Mnemonic::Vpmovmskb => emulate_vpmovmskb(ctx, ins),
        Mnemonic::Vpaddb
        | Mnemonic::Vpaddw
        | Mnemonic::Vpaddd
        | Mnemonic::Vpaddq
        | Mnemonic::Vpaddsb
        | Mnemonic::Vpaddsw
        | Mnemonic::Vpaddusb
        | Mnemonic::Vpaddusw
        | Mnemonic::Vpsubb
        | Mnemonic::Vpsubw
        | Mnemonic::Vpsubd
        | Mnemonic::Vpsubq
        | Mnemonic::Vpsubsb
        | Mnemonic::Vpsubsw
        | Mnemonic::Vpsubusb
        | Mnemonic::Vpsubusw
        | Mnemonic::Vpcmpeqb
        | Mnemonic::Vpcmpeqw
        | Mnemonic::Vpcmpeqd
        | Mnemonic::Vpcmpeqq
        | Mnemonic::Vpcmpgtb
        | Mnemonic::Vpcmpgtw
        | Mnemonic::Vpcmpgtd
        | Mnemonic::Vpcmpgtq
        | Mnemonic::Vpminsb
        | Mnemonic::Vpminsw
        | Mnemonic::Vpminsd
        | Mnemonic::Vpminub
        | Mnemonic::Vpminuw
        | Mnemonic::Vpminud
        | Mnemonic::Vpmaxsb
        | Mnemonic::Vpmaxsw
        | Mnemonic::Vpmaxsd
        | Mnemonic::Vpmaxub
        | Mnemonic::Vpmaxuw
        | Mnemonic::Vpmaxud
        | Mnemonic::Vpand
        | Mnemonic::Vpor
        | Mnemonic::Vpxor
        | Mnemonic::Vpandn
        | Mnemonic::Vpacksswb
        | Mnemonic::Vpackuswb
        | Mnemonic::Vpackssdw
        | Mnemonic::Vpackusdw
        | Mnemonic::Vpunpcklbw
        | Mnemonic::Vpunpckhbw
        | Mnemonic::Vpunpcklwd
        | Mnemonic::Vpunpckhwd
        | Mnemonic::Vpunpckldq
        | Mnemonic::Vpunpckhdq
        | Mnemonic::Vpunpcklqdq
        | Mnemonic::Vpunpckhqdq
        | Mnemonic::Vpmullw
        | Mnemonic::Vpmulhw
        | Mnemonic::Vpmulhuw
        | Mnemonic::Vpmulld
        | Mnemonic::Vpmuludq
        | Mnemonic::Vpmuldq
        | Mnemonic::Vpmaddwd
        | Mnemonic::Vpsadbw
        | Mnemonic::Vpshufb
        | Mnemonic::Vpshufd
        | Mnemonic::Vpshuflw
        | Mnemonic::Vpshufhw
        | Mnemonic::Vpsllw
        | Mnemonic::Vpslld
        | Mnemonic::Vpsllq
        | Mnemonic::Vpsrlw
        | Mnemonic::Vpsrld
        | Mnemonic::Vpsrlq
        | Mnemonic::Vpsraw
        | Mnemonic::Vpsrad
        | Mnemonic::Vpslldq
        | Mnemonic::Vpsrldq
        | Mnemonic::Vpalignr
        | Mnemonic::Vpblendw => unsafe { emulate_avx2_vec(ctx, ins) },
        _ => {
            tracing::error!(
                ip = format_args!("{:#x}", ins.ip()),
                mnemonic = ?ins.mnemonic(),
                "ud2_traps: unhandled trapped instruction"
            );
            false
        }
    }
}

/// Converts an IEEE-754 binary16 value to binary32 bits without relying on F16C.
fn f16_to_f32_bits_local(value: u16) -> u32 {
    let sign = u32::from(value & 0x8000) << 16;
    let exp = u32::from((value >> 10) & 0x1f);
    let frac = u32::from(value & 0x03ff);
    match exp {
        0 if frac == 0 => sign,
        0 => {
            let mut significand = frac;
            let mut unbiased = -14i32;
            while significand & 0x0400 == 0 {
                significand <<= 1;
                unbiased -= 1;
            }
            significand &= 0x03ff;
            sign | (((unbiased + 127) as u32) << 23) | (significand << 13)
        }
        0x1f => sign | 0x7f80_0000 | (frac << 13),
        _ => sign | ((exp + 112) << 23) | (frac << 13),
    }
}

#[derive(Clone, Copy, Debug)]
enum F16Rounding {
    NearestEven,
    Down,
    Up,
    TowardZero,
}

fn f16_rounding(imm8: u8, mxcsr: u32) -> F16Rounding {
    let mode = if imm8 & 4 != 0 { (mxcsr >> 13) & 3 } else { u32::from(imm8 & 3) };
    match mode {
        1 => F16Rounding::Down,
        2 => F16Rounding::Up,
        3 => F16Rounding::TowardZero,
        _ => F16Rounding::NearestEven,
    }
}

fn should_increment(sign: bool, truncated: u64, remainder: u64, halfway: Option<u64>, mode: F16Rounding) -> bool {
    if remainder == 0 { return false; }
    match mode {
        F16Rounding::NearestEven => halfway.is_some_and(|half| remainder > half || (remainder == half && truncated & 1 != 0)),
        F16Rounding::Down => sign,
        F16Rounding::Up => !sign,
        F16Rounding::TowardZero => false,
    }
}

/// Converts binary32 bits to IEEE-754 binary16 bits with F16C's four rounding modes.
fn f32_bits_to_f16(bits: u32, mode: F16Rounding) -> u16 {
    let sign = ((bits >> 16) & 0x8000) as u16;
    let negative = sign != 0;
    let exp = ((bits >> 23) & 0xff) as i32;
    let frac = bits & 0x7f_ff_ff;
    if exp == 255 {
        if frac == 0 { return sign | 0x7c00; }
        let payload = ((frac >> 13) as u16) | 0x0200;
        return sign | 0x7c00 | payload.max(1);
    }
    if exp == 0 {
        // All binary32 subnormals are below binary16's halfway-to-zero threshold.
        return match mode {
            F16Rounding::Up if !negative => sign | 1,
            F16Rounding::Down if negative => sign | 1,
            _ => sign,
        };
    }

    let unbiased = exp - 127;
    let significand = u64::from((1 << 23) | frac);
    if unbiased > 15 {
        return overflow_f16(sign, mode);
    }

    if unbiased >= -14 {
        let mut half_exp = (unbiased + 15) as u16;
        let truncated = (frac >> 13) as u64;
        let remainder = u64::from(frac & 0x1fff);
        if should_increment(negative, truncated, remainder, Some(0x1000), mode) {
            let rounded = truncated + 1;
            if rounded == 0x400 {
                half_exp += 1;
                if half_exp >= 31 { return overflow_f16(sign, mode); }
                return sign | (half_exp << 10);
            }
            return sign | (half_exp << 10) | rounded as u16;
        }
        return sign | (half_exp << 10) | truncated as u16;
    }

    // The hidden binary32 significand is shifted into the 10-bit subnormal field.
    let shift = (-1 - unbiased) as u32;
    let (truncated, remainder, halfway) = if shift >= 64 {
        (0u64, significand, None)
    } else {
        let mask = (1u64 << shift) - 1;
        let half = 1u64 << (shift - 1);
        (significand >> shift, significand & mask, Some(half))
    };
    let rounded = truncated + if should_increment(negative, truncated, remainder, halfway, mode) { 1 } else { 0 };
    if rounded >= 0x400 {
        sign | 0x0400
    } else {
        sign | rounded as u16
    }
}

fn overflow_f16(sign: u16, mode: F16Rounding) -> u16 {
    let negative = sign != 0;
    let to_infinity = matches!(mode, F16Rounding::NearestEven)
        || matches!(mode, F16Rounding::Up) && !negative
        || matches!(mode, F16Rounding::Down) && negative;
    sign | if to_infinity { 0x7c00 } else { 0x7bff }
}

#[cfg(test)]
mod f16c_software_tests {
    use super::*;

    #[test]
    fn all_half_values_round_trip_through_f32_except_nan_payload_normalization() {
        for raw in 0u16..=u16::MAX {
            let f = f16_to_f32_bits_local(raw);
            let back = f32_bits_to_f16(f, F16Rounding::NearestEven);
            if raw & 0x7c00 == 0x7c00 && raw & 0x03ff != 0 {
                assert_eq!(back & 0x7c00, 0x7c00, "NaN/Inf class for {raw:#06x}");
                assert_ne!(back & 0x03ff, 0, "NaN payload for {raw:#06x}");
            } else {
                assert_eq!(back, raw, "binary16 round-trip for {raw:#06x}");
            }
        }
    }

    #[test]
    fn f32_to_f16_handles_ties_and_directed_rounding() {
        let halfway = 1.0f32.to_bits() + (1 << 12);
        assert_eq!(f32_bits_to_f16(1.0f32.to_bits(), F16Rounding::NearestEven), 0x3c00);
        assert_eq!(f32_bits_to_f16(halfway, F16Rounding::NearestEven), 0x3c00);
        assert_eq!(f32_bits_to_f16(halfway, F16Rounding::Up), 0x3c01);
        assert_eq!(f32_bits_to_f16(halfway, F16Rounding::Down), 0x3c00);
        assert_eq!(f32_bits_to_f16((-(f32::from_bits(halfway))).to_bits(), F16Rounding::Down), 0xbc01);
        assert_eq!(f32_bits_to_f16((-(f32::from_bits(halfway))).to_bits(), F16Rounding::Up), 0xbc00);
        assert_eq!(f32_bits_to_f16(f32::INFINITY.to_bits(), F16Rounding::Down), 0x7c00);
        assert_eq!(f32_bits_to_f16(f32::MAX.to_bits(), F16Rounding::TowardZero), 0x7bff);
    }
}

#[cfg(windows)]
unsafe fn emulate_vcvtph2ps(ctx: &mut CONTEXT, ins: &Instruction) -> bool {
    if ins.op0_kind() != OpKind::Register {
        return false;
    }
    let dst = ins.op0_register();
    if !dst.is_xmm() && !dst.is_ymm() {
        return false;
    }
    let lanes = if dst.is_ymm() { 8 } else { 4 };
    let source_len = lanes * 2;
    let source = match ins.op1_kind() {
        OpKind::Register => unsafe { read_ymm_bytes(ctx, ins.op1_register()) },
        OpKind::Memory => {
            let Some(ea) = effective_address(ctx, ins) else { return false };
            if !crate::console_insn::readable_range(ea, source_len) {
                return false;
            }
            let mut bytes = [0u8; 32];
            unsafe { std::ptr::copy_nonoverlapping(ea as *const u8, bytes.as_mut_ptr(), source_len) };
            bytes
        }
        _ => return false,
    };
    let mut out = [0u8; 32];
    for i in 0..lanes {
        let off = i * 2;
        let half = u16::from_le_bytes([source[off], source[off + 1]]);
        let bits = f16_to_f32_bits_local(half);
        out[i * 4..i * 4 + 4].copy_from_slice(&bits.to_le_bytes());
    }
    unsafe { write_ymm_bytes(ctx, dst, &out) }
}

#[cfg(windows)]
unsafe fn emulate_vcvtps2ph(ctx: &mut CONTEXT, ins: &Instruction) -> bool {
    if ins.op1_kind() != OpKind::Register {
        return false;
    }
    let src = ins.op1_register();
    if !src.is_xmm() && !src.is_ymm() {
        return false;
    }
    let lanes = if src.is_ymm() { 8 } else { 4 };
    let source = unsafe { read_ymm_bytes(ctx, src) };
    let mxcsr = unsafe { ctx.Anonymous.FltSave.MxCsr };
    let rounding = f16_rounding(ins.immediate8(), mxcsr);
    let mut out = [0u8; 32];
    for i in 0..lanes {
        let off = i * 4;
        let bits = u32::from_le_bytes(source[off..off + 4].try_into().unwrap());
        let half = f32_bits_to_f16(bits, rounding);
        out[i * 2..i * 2 + 2].copy_from_slice(&half.to_le_bytes());
    }
    match ins.op0_kind() {
        OpKind::Register => unsafe { write_ymm_bytes(ctx, ins.op0_register(), &out) },
        OpKind::Memory => {
            let Some(ea) = effective_address(ctx, ins) else { return false };
            let len = lanes * 2;
            if !crate::console_insn::writable_range(ea, len) {
                return false;
            }
            unsafe { std::ptr::copy_nonoverlapping(out.as_ptr(), ea as *mut u8, len) };
            true
        }
        _ => false,
    }
}

#[cfg(windows)]
unsafe fn emulate_movbe(ctx: &mut CONTEXT, ins: &Instruction) -> bool {
    if ins.op0_kind() == OpKind::Register {
        let dst = ins.op0_register();
        let bits = dst.size() * 8;
        let Some(ea) = effective_address(ctx, ins) else {
            return false;
        };
        let mut buf = [0u8; 8];
        let len = (bits / 8).min(8);
        unsafe { std::ptr::copy_nonoverlapping(ea as *const u8, buf.as_mut_ptr(), len) };
        let val = match bits {
            16 => u16::from_be_bytes([buf[0], buf[1]]) as u64,
            32 => u32::from_be_bytes(buf[..4].try_into().unwrap()) as u64,
            64 => u64::from_be_bytes(buf),
            _ => return false,
        };
        write_gpr_sized(ctx, dst, val)
    } else if ins.op0_kind() == OpKind::Memory && ins.op1_kind() == OpKind::Register {
        let src = ins.op1_register();
        let bits = src.size() * 8;
        let Some(val) = read_gpr_sized(ctx, src) else {
            return false;
        };
        let Some(ea) = effective_address(ctx, ins) else {
            return false;
        };
        match bits {
            16 => unsafe { std::ptr::copy_nonoverlapping((val as u16).to_be_bytes().as_ptr(), ea as *mut u8, 2) },
            32 => unsafe { std::ptr::copy_nonoverlapping((val as u32).to_be_bytes().as_ptr(), ea as *mut u8, 4) },
            64 => unsafe { std::ptr::copy_nonoverlapping(val.to_be_bytes().as_ptr(), ea as *mut u8, 8) },
            _ => return false,
        }
        true
    } else {
        false
    }
}

#[cfg(windows)]
fn emulate_zcnt(ctx: &mut CONTEXT, ins: &Instruction, leading: bool) -> bool {
    let Some(dst_reg) = (ins.op0_kind() == OpKind::Register).then(|| ins.op0_register()) else {
        return false;
    };
    let bits = dst_reg.size() * 8;
    if !matches!(bits, 16 | 32 | 64) {
        return false;
    }
    let Some(raw) = (unsafe { read_op_u64(ctx, ins, 1, bits) }) else {
        return false;
    };
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    let val = raw & mask;
    let res = if val == 0 {
        bits as u64
    } else if leading {
        let unused = 64 - bits as u32;
        (val.leading_zeros().saturating_sub(unused)) as u64
    } else {
        val.trailing_zeros() as u64
    };
    if !write_gpr_sized(ctx, dst_reg, res) {
        return false;
    }
    // Clear CF(0), PF(2), AF(4), ZF(6), SF(7), OF(11), then set CF if src==0, ZF if res==0.
    const FLAG_MASK: u32 = (1 << 0) | (1 << 2) | (1 << 4) | (1 << 6) | (1 << 7) | (1 << 11);
    let mut flags = ctx.EFlags & !FLAG_MASK;
    if val == 0 {
        flags |= 1 << 0; // CF
    }
    if res == 0 {
        flags |= 1 << 6; // ZF
    }
    ctx.EFlags = flags;
    true
}

#[cfg(windows)]
fn emulate_vpmovmskb(ctx: &mut CONTEXT, ins: &Instruction) -> bool {
    if ins.op0_kind() != OpKind::Register || ins.op1_kind() != OpKind::Register {
        return false;
    }
    let src = unsafe { read_ymm_bytes(ctx, ins.op1_register()) };
    let lanes = if ins.op1_register().is_ymm() { 32 } else { 16 };
    let mut mask = 0u64;
    for (i, &b) in src[..lanes].iter().enumerate() {
        if (b & 0x80) != 0 {
            mask |= 1u64 << i;
        }
    }
    // Writing a 32-bit GPR zero-extends to 64 bits automatically in write_gpr_sized.
    write_gpr_sized(ctx, ins.op0_register(), mask)
}

#[cfg(windows)]
unsafe fn emulate_avx2_vec(ctx: &mut CONTEXT, ins: &Instruction) -> bool {
    if ins.op0_kind() != OpKind::Register || !ins.op0_register().is_ymm() {
        return false;
    }
    let dst_reg = ins.op0_register();
    let Some(a) = (unsafe { read_vec_op_32(ctx, ins, 1) }) else {
        return false;
    };
    let mut out = [0u8; 32];

    let op2_bytes: Option<[u8; 32]> = if ins.op_count() >= 3 && ins.op2_kind() != OpKind::Immediate8 {
        unsafe { read_vec_op_32_shift_or_vec(ctx, ins) }
    } else {
        None
    };

    match ins.mnemonic() {
        // 2-op shifts with imm8
        Mnemonic::Vpsllw | Mnemonic::Vpsrlw | Mnemonic::Vpsraw
        | Mnemonic::Vpslld | Mnemonic::Vpsrld | Mnemonic::Vpsrad
        | Mnemonic::Vpsllq | Mnemonic::Vpsrlq
        | Mnemonic::Vpslldq | Mnemonic::Vpsrldq => {
            if ins.op2_kind() == OpKind::Immediate8 {
                let cnt = ins.immediate8();
                match ins.mnemonic() {
                    Mnemonic::Vpsllw => map_u16_unary(&a, &mut out, |x| if cnt >= 16 { 0 } else { x << cnt }),
                    Mnemonic::Vpsrlw => map_u16_unary(&a, &mut out, |x| if cnt >= 16 { 0 } else { x >> cnt }),
                    Mnemonic::Vpsraw => map_u16_unary(&a, &mut out, |x| ((x as i16) >> cnt.min(15)) as u16),
                    Mnemonic::Vpslld => map_u32_unary(&a, &mut out, |x| if cnt >= 32 { 0 } else { x << cnt }),
                    Mnemonic::Vpsrld => map_u32_unary(&a, &mut out, |x| if cnt >= 32 { 0 } else { x >> cnt }),
                    Mnemonic::Vpsrad => map_u32_unary(&a, &mut out, |x| ((x as i32) >> cnt.min(31)) as u32),
                    Mnemonic::Vpsllq => map_u64_unary(&a, &mut out, |x| if cnt >= 64 { 0 } else { x << cnt }),
                    Mnemonic::Vpsrlq => map_u64_unary(&a, &mut out, |x| if cnt >= 64 { 0 } else { x >> cnt }),
                    Mnemonic::Vpslldq => shift_bytes_128(&a, &mut out, cnt, true),
                    Mnemonic::Vpsrldq => shift_bytes_128(&a, &mut out, cnt, false),
                    _ => unreachable!(),
                }
            } else {
                let Some(b) = op2_bytes else { return false };
                let cnt = u64::from_le_bytes(b[0..8].try_into().unwrap());
                match ins.mnemonic() {
                    Mnemonic::Vpsllw => map_u16_unary(&a, &mut out, |x| if cnt >= 16 { 0 } else { x << cnt }),
                    Mnemonic::Vpsrlw => map_u16_unary(&a, &mut out, |x| if cnt >= 16 { 0 } else { x >> cnt }),
                    Mnemonic::Vpsraw => map_u16_unary(&a, &mut out, |x| ((x as i16) >> cnt.min(15)) as u16),
                    Mnemonic::Vpslld => map_u32_unary(&a, &mut out, |x| if cnt >= 32 { 0 } else { x << cnt }),
                    Mnemonic::Vpsrld => map_u32_unary(&a, &mut out, |x| if cnt >= 32 { 0 } else { x >> cnt }),
                    Mnemonic::Vpsrad => map_u32_unary(&a, &mut out, |x| ((x as i32) >> cnt.min(31)) as u32),
                    Mnemonic::Vpsllq => map_u64_unary(&a, &mut out, |x| if cnt >= 64 { 0 } else { x << cnt }),
                    Mnemonic::Vpsrlq => map_u64_unary(&a, &mut out, |x| if cnt >= 64 { 0 } else { x >> cnt }),
                    _ => return false,
                }
            }
            return unsafe { write_ymm_bytes(ctx, dst_reg, &out) };
        }
        Mnemonic::Vpshufd => {
            let imm = ins.immediate8();
            for lane in [0usize, 16] {
                for d in 0..4 {
                    let sel = ((imm >> (d * 2)) & 3) as usize;
                    out[lane + d * 4..lane + d * 4 + 4]
                        .copy_from_slice(&a[lane + sel * 4..lane + sel * 4 + 4]);
                }
            }
            return unsafe { write_ymm_bytes(ctx, dst_reg, &out) };
        }
        Mnemonic::Vpshuflw | Mnemonic::Vpshufhw => {
            let imm = ins.immediate8();
            let high = ins.mnemonic() == Mnemonic::Vpshufhw;
            out.copy_from_slice(&a);
            for lane in [0usize, 16] {
                let off = if high { lane + 8 } else { lane };
                for w in 0..4 {
                    let sel = ((imm >> (w * 2)) & 3) as usize;
                    out[off + w * 2..off + w * 2 + 2]
                        .copy_from_slice(&a[off + sel * 2..off + sel * 2 + 2]);
                }
            }
            return unsafe { write_ymm_bytes(ctx, dst_reg, &out) };
        }
        _ => {}
    }

    let Some(b) = op2_bytes else { return false };
    match ins.mnemonic() {
        Mnemonic::Vpaddb => map_u8(&a, &b, &mut out, u8::wrapping_add),
        Mnemonic::Vpaddw => map_u16(&a, &b, &mut out, u16::wrapping_add),
        Mnemonic::Vpaddd => map_u32(&a, &b, &mut out, u32::wrapping_add),
        Mnemonic::Vpaddq => map_u64(&a, &b, &mut out, u64::wrapping_add),
        Mnemonic::Vpaddsb => map_u8(&a, &b, &mut out, |x, y| (x as i8).saturating_add(y as i8) as u8),
        Mnemonic::Vpaddsw => map_u16(&a, &b, &mut out, |x, y| (x as i16).saturating_add(y as i16) as u16),
        Mnemonic::Vpaddusb => map_u8(&a, &b, &mut out, u8::saturating_add),
        Mnemonic::Vpaddusw => map_u16(&a, &b, &mut out, u16::saturating_add),
        Mnemonic::Vpsubb => map_u8(&a, &b, &mut out, u8::wrapping_sub),
        Mnemonic::Vpsubw => map_u16(&a, &b, &mut out, u16::wrapping_sub),
        Mnemonic::Vpsubd => map_u32(&a, &b, &mut out, u32::wrapping_sub),
        Mnemonic::Vpsubq => map_u64(&a, &b, &mut out, u64::wrapping_sub),
        Mnemonic::Vpsubsb => map_u8(&a, &b, &mut out, |x, y| (x as i8).saturating_sub(y as i8) as u8),
        Mnemonic::Vpsubsw => map_u16(&a, &b, &mut out, |x, y| (x as i16).saturating_sub(y as i16) as u16),
        Mnemonic::Vpsubusb => map_u8(&a, &b, &mut out, u8::saturating_sub),
        Mnemonic::Vpsubusw => map_u16(&a, &b, &mut out, u16::saturating_sub),
        Mnemonic::Vpcmpeqb => map_u8(&a, &b, &mut out, |x, y| if x == y { 0xFF } else { 0 }),
        Mnemonic::Vpcmpeqw => map_u16(&a, &b, &mut out, |x, y| if x == y { 0xFFFF } else { 0 }),
        Mnemonic::Vpcmpeqd => map_u32(&a, &b, &mut out, |x, y| if x == y { u32::MAX } else { 0 }),
        Mnemonic::Vpcmpeqq => map_u64(&a, &b, &mut out, |x, y| if x == y { u64::MAX } else { 0 }),
        Mnemonic::Vpcmpgtb => map_u8(&a, &b, &mut out, |x, y| if (x as i8) > (y as i8) { 0xFF } else { 0 }),
        Mnemonic::Vpcmpgtw => map_u16(&a, &b, &mut out, |x, y| if (x as i16) > (y as i16) { 0xFFFF } else { 0 }),
        Mnemonic::Vpcmpgtd => map_u32(&a, &b, &mut out, |x, y| if (x as i32) > (y as i32) { u32::MAX } else { 0 }),
        Mnemonic::Vpcmpgtq => map_u64(&a, &b, &mut out, |x, y| if (x as i64) > (y as i64) { u64::MAX } else { 0 }),
        Mnemonic::Vpminsb => map_u8(&a, &b, &mut out, |x, y| (x as i8).min(y as i8) as u8),
        Mnemonic::Vpminsw => map_u16(&a, &b, &mut out, |x, y| (x as i16).min(y as i16) as u16),
        Mnemonic::Vpminsd => map_u32(&a, &b, &mut out, |x, y| (x as i32).min(y as i32) as u32),
        Mnemonic::Vpminub => map_u8(&a, &b, &mut out, u8::min),
        Mnemonic::Vpminuw => map_u16(&a, &b, &mut out, u16::min),
        Mnemonic::Vpminud => map_u32(&a, &b, &mut out, u32::min),
        Mnemonic::Vpmaxsb => map_u8(&a, &b, &mut out, |x, y| (x as i8).max(y as i8) as u8),
        Mnemonic::Vpmaxsw => map_u16(&a, &b, &mut out, |x, y| (x as i16).max(y as i16) as u16),
        Mnemonic::Vpmaxsd => map_u32(&a, &b, &mut out, |x, y| (x as i32).max(y as i32) as u32),
        Mnemonic::Vpmaxub => map_u8(&a, &b, &mut out, u8::max),
        Mnemonic::Vpmaxuw => map_u16(&a, &b, &mut out, u16::max),
        Mnemonic::Vpmaxud => map_u32(&a, &b, &mut out, u32::max),
        Mnemonic::Vpand => map_u8(&a, &b, &mut out, |x, y| x & y),
        Mnemonic::Vpor => map_u8(&a, &b, &mut out, |x, y| x | y),
        Mnemonic::Vpxor => map_u8(&a, &b, &mut out, |x, y| x ^ y),
        Mnemonic::Vpandn => map_u8(&a, &b, &mut out, |x, y| (!x) & y),
        Mnemonic::Vpmullw => map_u16(&a, &b, &mut out, u16::wrapping_mul),
        Mnemonic::Vpmulhw => map_u16(&a, &b, &mut out, |x, y| ((i32::from(x as i16) * i32::from(y as i16)) >> 16) as u16),
        Mnemonic::Vpmulhuw => map_u16(&a, &b, &mut out, |x, y| ((u32::from(x) * u32::from(y)) >> 16) as u16),
        Mnemonic::Vpmulld => map_u32(&a, &b, &mut out, u32::wrapping_mul),
        Mnemonic::Vpmuludq => map_u64(&a, &b, &mut out, |x, y| (x & 0xFFFF_FFFF) * (y & 0xFFFF_FFFF)),
        Mnemonic::Vpmuldq => map_u64(&a, &b, &mut out, |x, y| ((x as i32 as i64).wrapping_mul(y as i32 as i64)) as u64),
        Mnemonic::Vpmaddwd => {
            for i in 0..8 {
                let off = i * 4;
                let a0 = i16::from_le_bytes([a[off], a[off + 1]]) as i32;
                let a1 = i16::from_le_bytes([a[off + 2], a[off + 3]]) as i32;
                let b0 = i16::from_le_bytes([b[off], b[off + 1]]) as i32;
                let b1 = i16::from_le_bytes([b[off + 2], b[off + 3]]) as i32;
                let sum = a0.wrapping_mul(b0).wrapping_add(a1.wrapping_mul(b1));
                out[off..off + 4].copy_from_slice(&sum.to_le_bytes());
            }
        }
        Mnemonic::Vpsadbw => {
            for q in 0..4 {
                let off = q * 8;
                let mut sum = 0u16;
                for i in 0..8 {
                    sum += a[off + i].abs_diff(b[off + i]) as u16;
                }
                out[off..off + 8].copy_from_slice(&(sum as u64).to_le_bytes());
            }
        }
        Mnemonic::Vpshufb => {
            for lane in [0usize, 16] {
                for i in 0..16 {
                    let ctrl = b[lane + i];
                    out[lane + i] = if (ctrl & 0x80) != 0 {
                        0
                    } else {
                        a[lane + usize::from(ctrl & 0x0F)]
                    };
                }
            }
        }
        Mnemonic::Vpalignr => {
            let imm = ins.immediate8() as usize;
            for lane in [0usize, 16] {
                let mut cat = [0u8; 32];
                cat[..16].copy_from_slice(&b[lane..lane + 16]);
                cat[16..].copy_from_slice(&a[lane..lane + 16]);
                for i in 0..16 {
                    let idx = imm + i;
                    out[lane + i] = if idx < 32 { cat[idx] } else { 0 };
                }
            }
        }
        Mnemonic::Vpblendw => {
            let imm = ins.immediate8();
            for lane in [0usize, 16] {
                for w in 0..8 {
                    let src = if ((imm >> w) & 1) != 0 { &b } else { &a };
                    out[lane + w * 2..lane + w * 2 + 2]
                        .copy_from_slice(&src[lane + w * 2..lane + w * 2 + 2]);
                }
            }
        }
        Mnemonic::Vpacksswb | Mnemonic::Vpackuswb => {
            let unsigned = ins.mnemonic() == Mnemonic::Vpackuswb;
            for lane in [0usize, 16] {
                for i in 0..8 {
                    let v = i16::from_le_bytes([a[lane + i * 2], a[lane + i * 2 + 1]]);
                    out[lane + i] = if unsigned {
                        v.clamp(0, 255) as u8
                    } else {
                        v.clamp(-128, 127) as i8 as u8
                    };
                    let v2 = i16::from_le_bytes([b[lane + i * 2], b[lane + i * 2 + 1]]);
                    out[lane + 8 + i] = if unsigned {
                        v2.clamp(0, 255) as u8
                    } else {
                        v2.clamp(-128, 127) as i8 as u8
                    };
                }
            }
        }
        Mnemonic::Vpackssdw | Mnemonic::Vpackusdw => {
            let unsigned = ins.mnemonic() == Mnemonic::Vpackusdw;
            for lane in [0usize, 16] {
                for i in 0..4 {
                    let v = i32::from_le_bytes(a[lane + i * 4..lane + i * 4 + 4].try_into().unwrap());
                    let packed = if unsigned {
                        v.clamp(0, 65535) as u16
                    } else {
                        v.clamp(-32768, 32767) as i16 as u16
                    };
                    out[lane + i * 2..lane + i * 2 + 2].copy_from_slice(&packed.to_le_bytes());

                    let v2 = i32::from_le_bytes(b[lane + i * 4..lane + i * 4 + 4].try_into().unwrap());
                    let packed2 = if unsigned {
                        v2.clamp(0, 65535) as u16
                    } else {
                        v2.clamp(-32768, 32767) as i16 as u16
                    };
                    out[lane + 8 + i * 2..lane + 8 + i * 2 + 2].copy_from_slice(&packed2.to_le_bytes());
                }
            }
        }
        Mnemonic::Vpunpcklbw | Mnemonic::Vpunpckhbw => {
            let off = if ins.mnemonic() == Mnemonic::Vpunpckhbw { 8 } else { 0 };
            for lane in [0usize, 16] {
                for i in 0..8 {
                    out[lane + i * 2] = a[lane + off + i];
                    out[lane + i * 2 + 1] = b[lane + off + i];
                }
            }
        }
        Mnemonic::Vpunpcklwd | Mnemonic::Vpunpckhwd => {
            let off = if ins.mnemonic() == Mnemonic::Vpunpckhwd { 8 } else { 0 };
            for lane in [0usize, 16] {
                for i in 0..4 {
                    out[lane + i * 4..lane + i * 4 + 2]
                        .copy_from_slice(&a[lane + off + i * 2..lane + off + i * 2 + 2]);
                    out[lane + i * 4 + 2..lane + i * 4 + 4]
                        .copy_from_slice(&b[lane + off + i * 2..lane + off + i * 2 + 2]);
                }
            }
        }
        Mnemonic::Vpunpckldq | Mnemonic::Vpunpckhdq => {
            let off = if ins.mnemonic() == Mnemonic::Vpunpckhdq { 8 } else { 0 };
            for lane in [0usize, 16] {
                for i in 0..2 {
                    out[lane + i * 8..lane + i * 8 + 4]
                        .copy_from_slice(&a[lane + off + i * 4..lane + off + i * 4 + 4]);
                    out[lane + i * 8 + 4..lane + i * 8 + 8]
                        .copy_from_slice(&b[lane + off + i * 4..lane + off + i * 4 + 4]);
                }
            }
        }
        Mnemonic::Vpunpcklqdq | Mnemonic::Vpunpckhqdq => {
            let off = if ins.mnemonic() == Mnemonic::Vpunpckhqdq { 8 } else { 0 };
            for lane in [0usize, 16] {
                out[lane..lane + 8].copy_from_slice(&a[lane + off..lane + off + 8]);
                out[lane + 8..lane + 16].copy_from_slice(&b[lane + off..lane + off + 8]);
            }
        }
        _ => return false,
    }

    unsafe { write_ymm_bytes(ctx, dst_reg, &out) }
}

fn map_u8(a: &[u8; 32], b: &[u8; 32], out: &mut [u8; 32], f: impl Fn(u8, u8) -> u8) {
    for i in 0..32 {
        out[i] = f(a[i], b[i]);
    }
}

fn map_u16(a: &[u8; 32], b: &[u8; 32], out: &mut [u8; 32], f: impl Fn(u16, u16) -> u16) {
    for i in 0..16 {
        let off = i * 2;
        let x = u16::from_le_bytes([a[off], a[off + 1]]);
        let y = u16::from_le_bytes([b[off], b[off + 1]]);
        out[off..off + 2].copy_from_slice(&f(x, y).to_le_bytes());
    }
}

fn map_u32(a: &[u8; 32], b: &[u8; 32], out: &mut [u8; 32], f: impl Fn(u32, u32) -> u32) {
    for i in 0..8 {
        let off = i * 4;
        let x = u32::from_le_bytes(a[off..off + 4].try_into().unwrap());
        let y = u32::from_le_bytes(b[off..off + 4].try_into().unwrap());
        out[off..off + 4].copy_from_slice(&f(x, y).to_le_bytes());
    }
}

fn map_u64(a: &[u8; 32], b: &[u8; 32], out: &mut [u8; 32], f: impl Fn(u64, u64) -> u64) {
    for i in 0..4 {
        let off = i * 8;
        let x = u64::from_le_bytes(a[off..off + 8].try_into().unwrap());
        let y = u64::from_le_bytes(b[off..off + 8].try_into().unwrap());
        out[off..off + 8].copy_from_slice(&f(x, y).to_le_bytes());
    }
}

fn map_u16_unary(a: &[u8; 32], out: &mut [u8; 32], f: impl Fn(u16) -> u16) {
    for i in 0..16 {
        let off = i * 2;
        let x = u16::from_le_bytes([a[off], a[off + 1]]);
        out[off..off + 2].copy_from_slice(&f(x).to_le_bytes());
    }
}

fn map_u32_unary(a: &[u8; 32], out: &mut [u8; 32], f: impl Fn(u32) -> u32) {
    for i in 0..8 {
        let off = i * 4;
        let x = u32::from_le_bytes(a[off..off + 4].try_into().unwrap());
        out[off..off + 4].copy_from_slice(&f(x).to_le_bytes());
    }
}

fn map_u64_unary(a: &[u8; 32], out: &mut [u8; 32], f: impl Fn(u64) -> u64) {
    for i in 0..4 {
        let off = i * 8;
        let x = u64::from_le_bytes(a[off..off + 8].try_into().unwrap());
        out[off..off + 8].copy_from_slice(&f(x).to_le_bytes());
    }
}

fn shift_bytes_128(a: &[u8; 32], out: &mut [u8; 32], cnt: u8, left: bool) {
    let n = cnt as usize;
    out.fill(0);
    if n >= 16 {
        return;
    }
    for lane in [0usize, 16] {
        if left {
            out[lane + n..lane + 16].copy_from_slice(&a[lane..lane + 16 - n]);
        } else {
            out[lane..lane + 16 - n].copy_from_slice(&a[lane + n..lane + 16]);
        }
    }
}

#[cfg(windows)]
unsafe fn read_vec_op_32(ctx: &CONTEXT, ins: &Instruction, op: u32) -> Option<[u8; 32]> {
    match ins.op_kind(op) {
        OpKind::Register => Some(unsafe { read_ymm_bytes(ctx, ins.op_register(op)) }),
        OpKind::Memory => {
            let ea = effective_address(ctx, ins)?;
            let mut buf = [0u8; 32];
            // SAFETY: title instruction's memory operand.
            unsafe { std::ptr::copy_nonoverlapping(ea as *const u8, buf.as_mut_ptr(), 32) };
            Some(buf)
        }
        _ => None,
    }
}

#[cfg(windows)]
unsafe fn read_vec_op_32_shift_or_vec(ctx: &CONTEXT, ins: &Instruction) -> Option<[u8; 32]> {
    match ins.op2_kind() {
        OpKind::Register => Some(unsafe { read_ymm_bytes(ctx, ins.op2_register()) }),
        OpKind::Memory => {
            let ea = effective_address(ctx, ins)?;
            let size = ins.memory_size().size();
            let mut buf = [0u8; 32];
            let copy_len = size.min(32);
            // SAFETY: title instruction's memory operand (16 or 32 bytes).
            unsafe { std::ptr::copy_nonoverlapping(ea as *const u8, buf.as_mut_ptr(), copy_len) };
            Some(buf)
        }
        _ => None,
    }
}

#[cfg(windows)]
unsafe fn read_op_u64(ctx: &CONTEXT, ins: &Instruction, op: u32, bits: usize) -> Option<u64> {
    match ins.op_kind(op) {
        OpKind::Register => read_gpr_sized(ctx, ins.op_register(op)),
        OpKind::Memory => {
            let ea = effective_address(ctx, ins)?;
            let mut buf = [0u8; 8];
            let len = (bits / 8).min(8);
            // SAFETY: title instruction's scalar memory operand.
            unsafe { std::ptr::copy_nonoverlapping(ea as *const u8, buf.as_mut_ptr(), len) };
            Some(u64::from_le_bytes(buf))
        }
        _ => None,
    }
}

#[cfg(windows)]
unsafe fn read_ymm_bytes(ctx: &CONTEXT, reg: Register) -> [u8; 32] {
    let idx = reg.number();
    let mut out = [0u8; 32];
    if idx >= 16 {
        return out;
    }
    // SAFETY: `XmmRegisters` holds XMM0..XMM15.
    let lo = unsafe { ctx.Anonymous.FltSave.XmmRegisters[idx] };
    out[0..8].copy_from_slice(&lo.Low.to_le_bytes());
    out[8..16].copy_from_slice(&(lo.High as u64).to_le_bytes());
    if reg.is_ymm() {
        let mut len = 0u32;
        // SAFETY: `ctx` is an exception context pointer.
        let p = unsafe { LocateXStateFeature(ctx, XSTATE_AVX, &mut len) };
        if !p.is_null() && len as usize >= std::mem::size_of::<[M128A; 16]>() {
            // SAFETY: OS-verified XSTATE_AVX region of 16 M128A entries.
            let hi = unsafe { (*(p as *const [M128A; 16]))[idx] };
            out[16..24].copy_from_slice(&hi.Low.to_le_bytes());
            out[24..32].copy_from_slice(&(hi.High as u64).to_le_bytes());
        }
    }
    out
}

#[cfg(windows)]
unsafe fn write_ymm_bytes(ctx: &mut CONTEXT, reg: Register, data: &[u8; 32]) -> bool {
    let idx = reg.number();
    if idx >= 16 {
        return false;
    }
    let lo = M128A {
        Low: u64::from_le_bytes(data[0..8].try_into().unwrap()),
        High: i64::from_le_bytes(data[8..16].try_into().unwrap()),
    };
    // SAFETY: `XmmRegisters` holds XMM0..XMM15.
    unsafe { ctx.Anonymous.FltSave.XmmRegisters[idx] = lo };

    let hi = if reg.is_ymm() {
        M128A {
            Low: u64::from_le_bytes(data[16..24].try_into().unwrap()),
            High: i64::from_le_bytes(data[24..32].try_into().unwrap()),
        }
    } else {
        M128A { Low: 0, High: 0 }
    };

    let mut len = 0u32;
    // SAFETY: queries AVX extended context pointer.
    let mut p = unsafe { LocateXStateFeature(ctx, XSTATE_AVX, &mut len) };
    if p.is_null() && reg.is_ymm() && (hi.Low != 0 || hi.High != 0) {
        let mut mask = 0u64;
        // SAFETY: ensures AVX XSTATE mask bit is set when allocated in CONTEXT_EX.
        if unsafe { GetXStateFeaturesMask(ctx, &mut mask) } != 0
            && unsafe { SetXStateFeaturesMask(ctx, mask | XSTATE_MASK_AVX) } != 0
        {
            p = unsafe { LocateXStateFeature(ctx, XSTATE_AVX, &mut len) };
        }
    }
    if !p.is_null() && len as usize >= std::mem::size_of::<[M128A; 16]>() {
        // SAFETY: OS-verified writable XSTATE_AVX region.
        unsafe { (*(p as *mut [M128A; 16]))[idx] = hi };
        true
    } else {
        hi.Low == 0 && hi.High == 0
    }
}

#[cfg(windows)]
fn effective_address(ctx: &CONTEXT, ins: &Instruction) -> Option<u64> {
    if !matches!(
        ins.segment_prefix(),
        Register::None | Register::DS | Register::SS | Register::CS | Register::ES
    ) {
        return None;
    }
    if ins.is_ip_rel_memory_operand() {
        return Some(ins.ip_rel_memory_address());
    }
    let base = match ins.memory_base() {
        Register::None => 0u64,
        r => read_gpr64_by_full(ctx, r)?,
    };
    let index = match ins.memory_index() {
        Register::None => 0u64,
        r => read_gpr64_by_full(ctx, r)?,
    };
    let scale = u64::from(ins.memory_index_scale());
    let ea = base
        .wrapping_add(index.wrapping_mul(scale))
        .wrapping_add(ins.memory_displacement64());
    if ins.memory_base().is_gpr32() || ins.memory_index().is_gpr32() {
        Some(ea & 0xffff_ffff)
    } else {
        Some(ea)
    }
}

#[cfg(windows)]
fn gpr64_mut(ctx: &mut CONTEXT, reg: Register) -> Option<&mut u64> {
    let full = reg.full_register();
    Some(match full {
        Register::RAX => &mut ctx.Rax,
        Register::RCX => &mut ctx.Rcx,
        Register::RDX => &mut ctx.Rdx,
        Register::RBX => &mut ctx.Rbx,
        Register::RSP => &mut ctx.Rsp,
        Register::RBP => &mut ctx.Rbp,
        Register::RSI => &mut ctx.Rsi,
        Register::RDI => &mut ctx.Rdi,
        Register::R8 => &mut ctx.R8,
        Register::R9 => &mut ctx.R9,
        Register::R10 => &mut ctx.R10,
        Register::R11 => &mut ctx.R11,
        Register::R12 => &mut ctx.R12,
        Register::R13 => &mut ctx.R13,
        Register::R14 => &mut ctx.R14,
        Register::R15 => &mut ctx.R15,
        _ => return None,
    })
}

#[cfg(windows)]
fn read_gpr64_by_full(ctx: &CONTEXT, reg: Register) -> Option<u64> {
    let val = match reg.full_register() {
        Register::RAX => ctx.Rax,
        Register::RCX => ctx.Rcx,
        Register::RDX => ctx.Rdx,
        Register::RBX => ctx.Rbx,
        Register::RSP => ctx.Rsp,
        Register::RBP => ctx.Rbp,
        Register::RSI => ctx.Rsi,
        Register::RDI => ctx.Rdi,
        Register::R8 => ctx.R8,
        Register::R9 => ctx.R9,
        Register::R10 => ctx.R10,
        Register::R11 => ctx.R11,
        Register::R12 => ctx.R12,
        Register::R13 => ctx.R13,
        Register::R14 => ctx.R14,
        Register::R15 => ctx.R15,
        _ => return None,
    };
    if reg.is_gpr32() {
        Some(val & 0xffff_ffff)
    } else {
        Some(val)
    }
}

#[cfg(windows)]
fn read_gpr_sized(ctx: &CONTEXT, reg: Register) -> Option<u64> {
    let full = read_gpr64_by_full(ctx, reg.full_register())?;
    match reg.size() {
        8 => Some(full),
        4 => Some(full & 0xffff_ffff),
        2 => Some(full & 0xffff),
        1 => match reg {
            Register::AH | Register::CH | Register::DH | Register::BH => Some((full >> 8) & 0xff),
            _ => Some(full & 0xff),
        },
        _ => None,
    }
}

#[cfg(windows)]
fn write_gpr_sized(ctx: &mut CONTEXT, reg: Register, val: u64) -> bool {
    let Some(slot) = gpr64_mut(ctx, reg) else {
        return false;
    };
    match reg.size() {
        8 => *slot = val,
        4 => *slot = val & 0xffff_ffff,
        2 => *slot = (*slot & !0xffff) | (val & 0xffff),
        1 => match reg {
            Register::AH | Register::CH | Register::DH | Register::BH => {
                *slot = (*slot & !0xff00) | ((val & 0xff) << 8);
            }
            _ => *slot = (*slot & !0xff) | (val & 0xff),
        },
        _ => return false,
    }
    true
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use iced_x86::{Decoder, DecoderOptions};
    use windows_sys::Win32::Foundation::EXCEPTION_ILLEGAL_INSTRUCTION;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, EXCEPTION_POINTERS, FlushInstructionCache,
        RemoveVectoredExceptionHandler,
    };

    const EXCEPTION_CONTINUE_EXECUTION: i32 = -1;
    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    unsafe extern "system" fn test_veh(info: *mut EXCEPTION_POINTERS) -> i32 {
        // SAFETY: OS passes valid exception pointers.
        unsafe {
            if (*(*info).ExceptionRecord).ExceptionCode == EXCEPTION_ILLEGAL_INSTRUCTION
                && has_traps()
                && emulate(&mut *(*info).ContextRecord)
            {
                return EXCEPTION_CONTINUE_EXECUTION;
            }
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    #[test]
    fn ud2_traps_emulate_vpaddd_and_tzcnt_on_host_xstate() {
        // Test snippet:
        //   mov rax, rcx             ; pointer to 32-byte input A (0..31) & output
        //   mov rdx, rdx             ; pointer to 32-byte input B (in RDX)
        //   vmovdqu ymm0, [rcx]      ; AVX1 load full YMM0
        //   vmovdqu ymm1, [rdx]      ; AVX1 load full YMM1
        //   <slot: 4 bytes ud2+nop>  ; simulated `vpaddd ymm0, ymm0, ymm1` (C5 FD FE C1)
        //   vmovdqu [rcx], ymm0      ; AVX1 store full YMM0
        //   mov r8d, r8d             ; R8D holds input for tzcnt
        //   <slot: 4 bytes ud2+nop>  ; simulated `tzcnt eax, r8d` (F3 41 0F BC C0? wait 4 bytes is tzcnt eax, ebx = F3 0F BC C3)
        //   vzeroupper
        //   ret
        let orig_vpaddd: [u8; 4] = [0xC5, 0xFD, 0xFE, 0xC1]; // vpaddd ymm0, ymm0, ymm1
        let orig_tzcnt: [u8; 4] = [0xF3, 0x0F, 0xBC, 0xC3]; // tzcnt eax, ebx
        let buf = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                4096,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            )
        } as *mut u8;
        assert!(!buf.is_null());

        let base_rip = buf as u64;
        let mut code: Vec<u8> = vec![
            0x53,                   // push rbx
            0x89, 0xC3,             // mov ebx, eax? wait arg3 r8d -> ebx: 44 89 C3
        ];
        code.clear();
        code.extend_from_slice(&[0x53]); // push rbx
        code.extend_from_slice(&[0x44, 0x89, 0xC3]); // mov ebx, r8d
        code.extend_from_slice(&[0xC5, 0xFE, 0x6F, 0x01]); // vmovdqu ymm0, [rcx]
        code.extend_from_slice(&[0xC5, 0xFE, 0x6F, 0x0A]); // vmovdqu ymm1, [rdx]
        let vpaddd_off = code.len();
        code.extend_from_slice(&[0x0F, 0x0B, 0x90, 0x90]); // ud2; nop; nop
        code.extend_from_slice(&[0xC5, 0xFE, 0x7F, 0x01]); // vmovdqu [rcx], ymm0
        let tzcnt_off = code.len();
        code.extend_from_slice(&[0x0F, 0x0B, 0x90, 0x90]); // ud2; nop; nop
        code.extend_from_slice(&[0xC5, 0xF8, 0x77]); // vzeroupper
        code.extend_from_slice(&[0x5B]); // pop rbx
        code.extend_from_slice(&[0xC3]); // ret

        let ins_vpaddd = Decoder::with_ip(
            64,
            &orig_vpaddd,
            base_rip + vpaddd_off as u64,
            DecoderOptions::NONE,
        )
        .decode();
        let ins_tzcnt = Decoder::with_ip(
            64,
            &orig_tzcnt,
            base_rip + tzcnt_off as u64,
            DecoderOptions::NONE,
        )
        .decode();
        register_ud2_traps([ins_vpaddd, ins_tzcnt]);

        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), buf, code.len());
            FlushInstructionCache(GetCurrentProcess(), buf as _, code.len());
        }

        let veh = unsafe { AddVectoredExceptionHandler(1, Some(test_veh)) };
        assert!(!veh.is_null());

        #[repr(align(32))]
        struct YmmBuf([u32; 8]);
        let mut a = YmmBuf([10, 20, 30, 40, 50, 60, 70, 80]);
        let b = YmmBuf([1, 2, 3, 4, 100, 200, 300, 400]);

        let func: unsafe extern "C" fn(*mut u32, *const u32, u32) -> u32 =
            unsafe { std::mem::transmute(buf) };
        let res_tz = unsafe { func(a.0.as_mut_ptr(), b.0.as_ptr(), 0x0010_8000) };
        let res_tz_zero = unsafe { func(a.0.as_mut_ptr(), b.0.as_ptr(), 0) };

        unsafe {
            RemoveVectoredExceptionHandler(veh);
            VirtualFree(buf as _, 0, MEM_RELEASE);
        }

        assert_eq!(res_tz, 15);
        assert_eq!(res_tz_zero, 32);
        // Second call added `b` a second time, checking BOTH low 128 and high 128 YMM lanes!
        assert_eq!(a.0, [12, 24, 36, 48, 250, 460, 670, 880]);
    }
}
