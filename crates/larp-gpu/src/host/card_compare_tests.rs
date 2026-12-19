use super::{CardCompares, inflight_piece_from, join_ranges};
use crate::shadow::CardSpan;

const PIECE: u32 = 65_536;

fn span(skew: u32, from: u32, to: u32) -> CardSpan {
    let first = (skew + from) / PIECE;
    let pieces = (skew + to).div_ceil(PIECE) - first;
    CardSpan { from, to, first, pieces, skew }
}

#[test]
fn disjoint_writes_share_one_compare_and_fetch_run() {
    // The two declaration densities from Xyzstk's larpcity/larp#3392.
    for (stride, declarations) in [(256, 4096), (PIECE, 16)] {
        let mut plan = CardCompares::new(7, 23 * 4);
        let mut count = 0;
        for offset in (0..16 * PIECE).step_by(stride as usize) {
            let s = span(0, offset, offset + 1);
            assert_eq!(plan.add(0, &s, true), Some(7 + offset / PIECE));
            count += 1;
        }
        assert_eq!(count, declarations);
        assert_eq!(plan.runs.len(), 1);
        assert_eq!(plan.runs[0].constants(1 << 20), [0, 0, 1 << 20, 16, 28]);
        assert_eq!(plan.next, 23);
    }
}

#[test]
fn shared_flags_and_slot_offsets_match_individual_byte_declarations() {
    // Per-byte reference, independent of how spans and runs are partitioned.
    // Include two distinct buffers with identical piece indices and skew.
    let mut plan = CardCompares::new(9, 1024);
    let mut ranges = Vec::new();
    let mut expected = Vec::new();
    for skew in [0, 0, 1, 15, 16, PIECE - 1] {
        let owner = ranges.len();
        let edge = (2 * PIECE - skew) as usize;
        let p = PIECE as usize;
        let mut writes = vec![
            (edge + 4 * p, edge + 4 * p + 3),
            (edge - 5, edge + 7),
            (0, 1),
            (edge + 9, edge + 17),
            (edge + 2 * p - 1, edge + 2 * p + 1),
            (3, 4),
            (edge + 4, edge + 8),
            (edge + p - 2, edge + p),
        ];
        join_ranges(&mut writes, []);
        for (from, to) in writes {
            let s = span(skew, from as u32, to as u32);
            let at = plan.add(owner, &s, true).unwrap();
            ranges.push((owner, s, at));
            for byte in from..to {
                expected.push((owner, byte, (byte + skew as usize) / p));
            }
        }
    }

    // Pieces 0..=4 and 6 per buffer. No dispatch or result for hole 5.
    assert_eq!(plan.runs.len(), 6 * 2);
    assert_eq!(plan.next, 9 + 6 * 6);
    let mut slots = vec![None; plan.next as usize];
    for run in &plan.runs {
        let [first, skew, _, pieces, out_at] = run.constants(7 * u64::from(PIECE));
        for i in 0..pieces {
            let slot = &mut slots[(out_at / 4 + i) as usize];
            assert!(slot.replace((run.owner, skew, first + i)).is_none());
        }
    }
    assert!(slots[..9].iter().all(Option::is_none));
    let mut actual = Vec::new();
    for (owner, s, at) in ranges {
        for i in 0..s.pieces {
            let (buffer, skew, piece) = slots[(at + i) as usize].unwrap();
            assert_eq!((buffer, skew), (owner, s.skew));
            let lo = (piece * PIECE).saturating_sub(skew);
            let hi = (piece + 1) * PIECE - skew;
            let slot_start = inflight_piece_from(&s, i);
            assert_eq!(slot_start, (lo & !15) as usize);
            for byte in lo.max(s.from)..hi.min(s.to) {
                actual.push((buffer, byte as usize, piece as usize));
            }
        }
    }
    assert_eq!(actual, expected);
}

#[test]
fn different_buffers_skews_and_submissions_cannot_reuse_flags() {
    for (owner, skew) in [(1, 4), (0, 12)] {
        for offset in [0, PIECE] {
            let mut plan = CardCompares::new(0, 16);
            assert_eq!(plan.add(0, &span(4, 0, 1), true), Some(0));
            let other = span(skew, offset, offset + 1);
            assert_eq!(plan.add(owner, &other, true), Some(1));
            assert_eq!(plan.runs.len(), 2);
            assert_eq!((plan.runs[1].owner, plan.runs[1].skew), (owner, skew));
            let mut next = CardCompares::new(plan.next, 16);
            assert_eq!(next.add(0, &other, true), Some(2));
        }
    }
}

#[test]
fn fallback_does_not_partially_reserve_or_extend_a_run() {
    let mut plan = CardCompares::new(5, 7 * 4 + 3);
    let one = span(0, 0, 1);
    assert_eq!(plan.add(0, &one, false), None);
    assert!(plan.runs.is_empty());
    assert_eq!(plan.add(1, &one, true), Some(5));
    assert_eq!(plan.add(1, &span(0, 2, 2 * PIECE + 1), true), None);
    assert_eq!(plan.next, 6);
    assert_eq!(plan.runs[0].pieces, 1);
    let last = span(0, 2 * PIECE + 2, 2 * PIECE + 3);
    assert_eq!(plan.add(1, &last, true), Some(6));
    assert_eq!(plan.add(1, &span(0, 2 * PIECE + 4, 3 * PIECE), true), Some(6));
    assert_eq!(plan.add(2, &one, true), None);
    assert_eq!(plan.next, 7);
    assert_eq!(plan.runs.len(), 2);
}

#[test]
fn piece_and_result_address_overflow_fall_back_without_wrapping() {
    let one = span(0, 0, 1);
    let mut plan = CardCompares::new(0, u64::MAX);
    for (first, pieces) in [(0, 0), (0, 65_536), (65_535, 1), (u32::MAX, 1)] {
        assert_eq!(plan.add(0, &CardSpan { first, pieces, ..one }, true), None);
    }
    assert!(plan.runs.is_empty());
    assert_eq!(plan.next, 0);
    for taken in [u32::MAX / 4 + 1, u32::MAX] {
        let mut full = CardCompares::new(taken, u64::MAX);
        assert_eq!(full.add(0, &one, true), None);
        assert!(full.runs.is_empty());
        assert_eq!(full.next, taken);
    }
}
