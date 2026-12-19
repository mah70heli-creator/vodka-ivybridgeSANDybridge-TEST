//! Issue #271 (larp #2998): CS_GenerateRayCoords (022eb4531da1421b), the
//! atmospheric fog's classifier, must not let a padded lane of a partial 2x2
//! group reserve a tile-list slot. The rule's decoded bounds guard is run on a
//! synthetic fog dispatch.
//!
//! Here, not in `src/`: `emit/by_hash.rs` is among `larp_shader::sources`, and
//! a test added to it would change the key of every kept translation.

use larp_shader::gfx10::{self, Fields, Operand};

const GUARD: &[u32] = include!("../src/emit/by_hash/fog_tile_bounds.rs");

fn bounds_compares() -> [(usize, usize); 2] {
    // Stand in for the append and early-exit paths with distinct s_endpgms.
    let end = 0x7b4 - 0x750;
    let mut code = vec![0xbf81_0000_u32; end / 4 + 1];
    code[..GUARD.len()].copy_from_slice(GUARD);
    let bytes: Vec<_> = code.into_iter().flat_map(u32::to_le_bytes).collect();
    let ins = gfx10::decode(&bytes).unwrap();
    assert_eq!(ins.len(), 5);
    assert_eq!(ins[2].name(), Some("s_cbranch_execz"));
    assert_eq!(ins[3].offset, GUARD.len() * 4);
    assert_eq!(ins[4].offset, end);

    std::array::from_fn(|i| {
        assert_eq!(ins[i].name(), Some("v_cmpx_gt_u32"));
        let Fields::Valu(operands) = ins[i].fields(false) else {
            panic!("expected a vector compare");
        };
        let [Operand::Scalar { code, .. }, Operand::Vector { reg, .. }] = operands.src[..] else {
            panic!("expected a scalar dimension and a vector coordinate");
        };
        let dimension = match code {
            12 => 0, // width
            13 => 1, // height
            _ => panic!("unexpected dimension register s{code}"),
        };
        let coordinate = match reg {
            0 => 0, // x
            5 => 1, // y
            _ => panic!("unexpected coordinate register v{reg}"),
        };
        (dimension, coordinate)
    })
}

// An empty EXEC branches around the append. Partial groups fall through
// with the surviving lanes still active.
fn append_lanes(
    compares: [(usize, usize); 2],
    size: [u32; 2],
    tiles: [[u32; 2]; 4],
) -> Option<[bool; 4]> {
    let mut exec = [true; 4];
    for (dimension, coordinate) in compares {
        for (active, tile) in exec.iter_mut().zip(tiles) {
            *active &= size[dimension] > tile[coordinate];
        }
    }
    exec.contains(&true).then_some(exec)
}

#[test]
fn partial_fog_groups_only_reserve_visible_tiles() {
    const SIZES: [u32; 5] = [1, 2, 159, 160, 161];
    let compares = bounds_compares();
    for width in SIZES {
        for height in SIZES {
            let size = [width, height];
            // Move a synthetic straight class boundary past each edge of the grid.
            for axis in 0..2 {
                let n = size[axis];
                for split in [0, 1, 2, n.saturating_sub(1), n, n + 1] {
                    let mut lists = [Vec::new(), Vec::new()];
                    // Include one wholly padded group on each axis to hit the early exit.
                    for y in (0..height + 2).step_by(2) {
                        for x in (0..width + 2).step_by(2) {
                            let tiles = [[x, y], [x + 1, y], [x, y + 1], [x + 1, y + 1]];
                            let Some(exec) = append_lanes(compares, size, tiles) else {
                                continue;
                            };
                            for (active, tile) in exec.into_iter().zip(tiles) {
                                if active {
                                    let class = usize::from(tile[axis] < split);
                                    lists[class].push(tile);
                                }
                            }
                        }
                    }
                    assert_eq!(lists[1].len(), (split.min(n) * size[1 - axis]) as usize);
                    let mut seen = vec![false; (width * height) as usize];
                    for [x, y] in lists.into_iter().flatten() {
                        assert!(
                            x < width && y < height,
                            "tile ({x},{y}) outside {width}x{height}"
                        );
                        let slot = &mut seen[(y * width + x) as usize];
                        assert!(!*slot, "duplicate tile ({x},{y}) in {width}x{height}");
                        *slot = true;
                    }
                    assert!(
                        seen.iter().all(|&present| present),
                        "missing tile in {width}x{height}"
                    );
                }
            }
        }
    }
}

#[test]
fn fog_guard_checks_unsigned_coordinates_before_append() {
    let compares = bounds_compares();
    for axis in 0..2 {
        // -1 and INT_MIN as register bits. A high coordinate on one axis
        // must not alias a visible tile via packing or slot arithmetic.
        let tiles_at = |values: [u32; 4]| {
            values.map(|value| {
                let mut tile = [0, 0];
                tile[axis] = value;
                tile
            })
        };
        assert_eq!(
            append_lanes(
                compares,
                [160, 160],
                tiles_at([159, 160, u32::MAX, 1 << 31])
            ),
            Some([true, false, false, false])
        );

        // Predicate-only limits, independent of supported texture extents.
        // Exercise both sides of the unsigned sign bit and the largest
        // representable bound without allocating a grid or adding one to MAX.
        for (bound, coords, expected) in [
            (0, [0, 1, 1 << 31, u32::MAX], None),
            (
                1 << 31,
                [i32::MAX as u32, 1 << 31, u32::MAX - 1, u32::MAX],
                Some([true, false, false, false]),
            ),
            (
                u32::MAX,
                [i32::MAX as u32, 1 << 31, u32::MAX - 1, u32::MAX],
                Some([true, true, true, false]),
            ),
        ] {
            let mut size = [1, 1];
            size[axis] = bound;
            assert_eq!(append_lanes(compares, size, tiles_at(coords)), expected);
        }
    }
}

#[test]
fn largest_fog_grid_keeps_both_lists_addressable() {
    // D3D12_REQ_TEXTURE2D_U_OR_V_DIMENSION, in texels. The reconstruction
    // dispatch processes 8x8 texels per tile.
    const D3D12_TEXTURE_AXIS: u32 = 16_384;
    let axis = D3D12_TEXTURE_AXIS.div_ceil(8);
    let last = axis - 1;
    let tiles = [[last, last], [axis, last], [last, axis], [u32::MAX, last]];
    assert_eq!(
        append_lanes(bounds_compares(), [axis, axis], tiles),
        Some([true, false, false, false])
    );

    // The shader has a signed 32-bit stride and adds the list-local index
    // to either zero or that stride. Check the last possible entry.
    let axis = i32::try_from(axis).unwrap();
    let stride = axis.checked_mul(axis).unwrap();
    assert_eq!(stride, 4_194_304);
    assert_eq!(stride.checked_add(stride - 1), Some(8_388_607));
}
