//! Sun tile edits adapted from @frizzynero (nerofrizzy/Whiskey v0.1.1).
//! Exercise both settings without mutating the environment of other tests.
use super::{
    Feed, apply_code_rules, code_rules_for, code_rules_with, feed_code, feed_replacements,
    lds_rule, replace_code, sun_tile_requested,
};

const LEN: usize = 7424;
const FNV: u64 = 0x7c6d_ae8c_1b0c_607b;
const EDITS: [(usize, u32); 2] = [(0x1330, 0x8709_8F14), (0x1354, 0x98AE_0809)];

#[test]
fn only_an_explicit_zero_disables_the_matching_program() {
    assert!(!sun_tile_requested(Some("0")));
    for value in [
        None,
        Some(""),
        Some("1"),
        Some("true"),
        Some("on"),
        Some(" 1 "),
    ] {
        assert!(sun_tile_requested(value));
    }
    for (len, fnv, enabled) in [
        (LEN, FNV, false),
        (LEN + 4, FNV, true),
        (LEN, FNV ^ 1, true),
        (LEN, 0x2f03_a2df_1050_3cef, true), // container ID, not stored-code FNV
    ] {
        let rules = code_rules_with(len, fnv, || enabled);
        let mut f = Feed(blake3::Hasher::new());
        assert!(!feed_replacements(&mut f, rules));
        assert_eq!(f.0.finalize(), blake3::hash(&[]));
    }
    let mut unrelated = vec![0x5a; LEN];
    replace_code(&mut unrelated);
    assert_eq!(unrelated, vec![0x5a; LEN]);
}

#[test]
fn both_edits_are_keyed_in_order_without_lds_or_unrelated_changes() {
    let mut expected = blake3::Hasher::new();
    for (at, word) in EDITS {
        // Code tag, stored key, byte range, word list and every_host.
        for n in [
            1,
            LEN as u64,
            FNV,
            at as u64,
            (at + 4) as u64,
            1,
            u64::from(word),
            1,
        ] {
            expected.update(&n.to_le_bytes());
        }
    }
    let mut f = Feed(blake3::Hasher::new());
    assert!(feed_replacements(
        &mut f,
        code_rules_with(LEN, FNV, || true)
    ));
    assert_eq!(f.0.finalize(), expected.finalize());
    assert_eq!(lds_rule(LEN, FNV), None);

    // Check the actual process setting used by both postfx and the shader cache.
    let enabled = std::env::var("LARP_SUN_TILE_PACK").ok().as_deref() != Some("0");
    assert_eq!(
        code_rules_for(LEN, FNV).count(),
        if enabled { 2 } else { 0 }
    );
    let mut active = Feed(blake3::Hasher::new());
    assert_eq!(feed_code(&mut active, LEN, FNV), enabled);
    let want = if enabled {
        expected.finalize()
    } else {
        blake3::hash(&[])
    };
    assert_eq!(active.0.finalize(), want);

    // The existing water program has rules of its own, in either setting.
    let water = |on| {
        let mut f = Feed(blake3::Hasher::new());
        let rules = code_rules_with(78528, 0x50dd_1599_dd20_8467, || on);
        assert!(feed_replacements(&mut f, rules));
        f.0.finalize()
    };
    assert_eq!(water(true), water(false));
}

#[test]
fn only_the_shift_and_or_are_replaced() {
    // Re-encode the two original scalar instructions in a synthetic sentinel buffer.
    let mut code = vec![0xa5; LEN];
    code[0x1330..0x1334].copy_from_slice(&0x8F09_8414u32.to_le_bytes());
    code[0x1354..0x1358].copy_from_slice(&0x882E_0908u32.to_le_bytes());
    let mut expected = code.clone();
    apply_code_rules(&mut code, code_rules_with(LEN, FNV, || false));
    assert_eq!(code, expected);
    for (at, word) in EDITS {
        expected[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    apply_code_rules(&mut code, code_rules_with(LEN, FNV, || true));
    assert_eq!(code, expected);
    for ((at, _), text) in EDITS
        .into_iter()
        .zip(["s_and_b32 s9, s20, 15", "s_lshl4_add_u32 s46, s9, s8"])
    {
        let mut bytes = code[at..at + 4].to_vec();
        bytes.extend(0xBF81_0000u32.to_le_bytes()); // s_endpgm
        let insts = crate::gfx10::decode(&bytes).unwrap();
        assert_eq!(insts.len(), 2);
        for wave64 in [false, true] {
            assert_eq!(insts[0].text(wave64), text);
        }
    }
}

#[test]
fn packed_byte_preserves_both_nibbles_before_any_store_conversion() {
    let pack = |s20: u32, s8: u32| ((s20 & 15) << 4) + s8;
    for s20 in (0..=255u32).chain([0x8000_0000, 0xffff_fff0, u32::MAX]) {
        for s8 in 0..=15 {
            let packed = pack(s20, s8);
            assert_eq!(packed, ((s20 << 4) | s8) & 255);
            assert_eq!(packed >> 4, s20 & 15);
            assert_eq!(packed & 15, s8);
        }
    }
    // A saturating byte conversion would set bit 1. Truncation already preserves it.
    let original = (0x21u32 << 4) | 1;
    assert_eq!(original.min(255), 0xff);
    assert_eq!(pack(0x21, 1), 0x11);
    // The captured low-field bound matters. With overlapping bits, addition carries.
    let (s20, s8) = (1, 16);
    assert_eq!(pack(s20, s8), 32);
    assert_ne!(pack(s20, s8), (s20 << 4) | s8);
}
