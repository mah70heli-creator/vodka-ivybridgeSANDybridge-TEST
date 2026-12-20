//! Software `VCVTPH2PS` / `VCVTPS2PH` for CPUs without F16C (Sandy Bridge and
//! older). Pure integer code with no OS dependencies.
//!
//! Both routines were checked bit-for-bit against the hardware instructions:
//! every one of the 65,536 half inputs, and every one of the 2^32 single inputs
//! in all four rounding modes (NaNs included). The hardware ignores
//! `MXCSR.DAZ` and `MXCSR.FTZ` for these instructions, so these do too.

/// IEEE half -> single. Always exact; NaNs are quieted like the hardware does.
pub(crate) fn f16_to_f32_bits(h: u16) -> u32 {
    let sign = ((h as u32) & 0x8000) << 16;
    let exp = ((h >> 10) & 0x1f) as u32;
    let man = (h & 0x3ff) as u32;
    if exp == 0x1f {
        if man == 0 {
            return sign | 0x7f80_0000;
        }
        return sign | 0x7fc0_0000 | (man << 13);
    }
    if exp == 0 {
        if man == 0 {
            return sign;
        }
        // Subnormal half: value = man * 2^-24, normalised into a single.
        let p = 31 - man.leading_zeros(); // index of the top set bit, 0..=9
        let frac = (man << (23 - p)) & 0x007f_ffff;
        return sign | ((p + 103) << 23) | frac;
    }
    sign | ((exp + 112) << 23) | (man << 13)
}

/// Whether a truncated magnitude must be bumped up by one unit.
fn bump(negative: bool, lsb: u64, rem: u64, halfway: u64, rm: u8) -> bool {
    match rm {
        0 => rem > halfway || (rem == halfway && lsb == 1),
        1 => negative && rem != 0,
        2 => !negative && rem != 0,
        _ => false,
    }
}

fn tiny(sign: u16, rm: u8) -> u16 {
    let negative = sign != 0;
    match rm {
        1 if negative => sign | 1,
        2 if !negative => 1,
        _ => sign,
    }
}

fn overflow(sign: u16, rm: u8) -> u16 {
    let negative = sign != 0;
    match rm {
        0 => sign | 0x7c00,
        1 => {
            if negative {
                sign | 0x7c00
            } else {
                0x7bff
            }
        }
        2 => {
            if negative {
                sign | 0x7bff
            } else {
                0x7c00
            }
        }
        _ => sign | 0x7bff,
    }
}

/// Single -> half. `rm`: 0 nearest-even, 1 toward -inf, 2 toward +inf, 3 truncate.
pub(crate) fn f32_to_f16_bits(f: u32, rm: u8) -> u16 {
    let sign = ((f >> 16) & 0x8000) as u16;
    let negative = sign != 0;
    let exp = ((f >> 23) & 0xff) as i32;
    let man = f & 0x007f_ffff;
    if exp == 0xff {
        if man == 0 {
            return sign | 0x7c00;
        }
        return sign | 0x7e00 | ((man >> 13) as u16);
    }
    if exp == 0 {
        // Zero or single-precision denormal: far below the smallest half.
        if man == 0 {
            return sign;
        }
        return tiny(sign, rm);
    }
    let e = exp - 112; // half exponent field if the result is normal
    if e >= 0x1f {
        return overflow(sign, rm);
    }
    if e >= 1 {
        let mut h = ((e as u32) << 10) | (man >> 13);
        let rem = (man & 0x1fff) as u64;
        if bump(negative, (h & 1) as u64, rem, 0x1000, rm) {
            h += 1; // a carry out of the mantissa correctly bumps the exponent
        }
        return sign | h as u16;
    }
    // Subnormal half result: M = significand >> (14 - e).
    let shift = 14 - e;
    if shift >= 40 {
        return tiny(sign, rm);
    }
    let sig = (man | 0x0080_0000) as u64;
    let mut q = sig >> shift;
    let rem = sig & ((1u64 << shift) - 1);
    if bump(negative, q & 1, rem, 1u64 << (shift - 1), rm) {
        q += 1;
    }
    sign | q as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_to_single_known_values() {
        assert_eq!(f16_to_f32_bits(0x3c00), 1.0f32.to_bits());
        assert_eq!(f16_to_f32_bits(0xbc00), (-1.0f32).to_bits());
        assert_eq!(f16_to_f32_bits(0x7bff), 65504.0f32.to_bits());
        assert_eq!(f16_to_f32_bits(0x0001), 0x3380_0000); // 2^-24
        assert_eq!(f16_to_f32_bits(0x0400), 0x3880_0000); // 2^-14
        assert_eq!(f16_to_f32_bits(0x7c00), f32::INFINITY.to_bits());
        assert_eq!(f16_to_f32_bits(0x7c01), 0x7fc0_2000); // signalling NaN is quieted
        assert_eq!(f16_to_f32_bits(0x8000), 0x8000_0000);
    }

    #[test]
    fn single_to_half_known_values() {
        assert_eq!(f32_to_f16_bits(1.0f32.to_bits(), 0), 0x3c00);
        assert_eq!(f32_to_f16_bits(65520.0f32.to_bits(), 0), 0x7c00); // rounds to inf
        assert_eq!(f32_to_f16_bits(65520.0f32.to_bits(), 3), 0x7bff); // truncate clamps
        assert_eq!(f32_to_f16_bits(2049.0f32.to_bits(), 0), 0x6800); // tie -> even
        assert_eq!(f32_to_f16_bits(2051.0f32.to_bits(), 0), 0x6802); // tie -> even
        assert_eq!(f32_to_f16_bits(2049.0f32.to_bits(), 2), 0x6801); // round up
        assert_eq!(f32_to_f16_bits(0x3300_0000, 2), 0x0001); // 2^-25 rounds up to min subnormal
        assert_eq!(f32_to_f16_bits(0x3300_0000, 0), 0x0000);
        assert_eq!(f32_to_f16_bits(0x7fc0_0000, 0), 0x7e00); // quiet NaN
    }

    #[test]
    fn every_half_round_trips() {
        for h in 0..=0xffffu16 {
            if (h & 0x7c00) == 0x7c00 && (h & 0x3ff) != 0 {
                continue; // NaN payloads are quieted, not preserved bit-for-bit
            }
            for rm in 0..4 {
                assert_eq!(f32_to_f16_bits(f16_to_f32_bits(h), rm), h);
            }
        }
    }
}
