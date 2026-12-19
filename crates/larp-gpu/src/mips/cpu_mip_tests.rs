use super::*;
use larp_formats::texture::{Desc, Dimension, Layout, Swizzle};
use std::mem::MaybeUninit;

fn layout(block: u32, element_bytes: u32, dimension: Dimension) -> Layout {
    Layout::new(&Desc {
        dimension,
        width: 67,
        height: 19,
        depth: 3,
        mips: 2,
        element_bytes,
        block,
        samples: 1,
        swizzle: Swizzle::SW_64KB_S,
    })
    .unwrap()
}

fn part(slice: u32, rows: u32, pitch: u32) -> crate::texture::Part {
    let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    footprint.Footprint.RowPitch = pitch;
    footprint.Footprint.Depth = 1;
    crate::texture::Part { mip: 0, slice, footprint, rows }
}

#[test]
fn tight_and_padded_uploads_match_array_and_relocated_block_rows() {
    for (block, element_bytes) in [(1, 4), (4, 8), (4, 16)] {
        let layout = layout(block, element_bytes, Dimension::Tex2d);
        let m = layout.mips[0];
        let row = (m.width * element_bytes) as usize;
        let len = row * m.height as usize;
        let image: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        let mut tiled = vec![0; layout.size as usize];
        layout.tile(&mut tiled, 0, 2, &image, row, len).unwrap();
        let (start, end) = place(&layout, 0, 2);
        let moved = relocated(&layout, 2, start, end - start, &[(0, 2)], 0);
        let bytes = &tiled[start as usize..end as usize];
        for (r, src, slice) in [(&layout, tiled.as_slice(), 2), (&moved, bytes, 0)] {
            for pitch in [row, row.next_multiple_of(256)] {
                let span = pitch * (m.height as usize - 1) + row;
                let mut upload = vec![MaybeUninit::new(0xcd); span + 1];
                let p = part(slice, m.height, pitch as u32);
                let cpu = cpu_mip0(r, src, &p, row as u64, &mut upload[..span]).unwrap();
                assert_eq!(cpu, image);
                for (i, byte) in upload.into_iter().enumerate() {
                    let expected = if i < span && i % pitch < row {
                        image[i / pitch * row + i % pitch]
                    } else {
                        0xcd
                    };
                    // SAFETY: every byte started initialized, including padding.
                    assert_eq!(unsafe { byte.assume_init() }, expected);
                }
            }
        }
    }
}

#[test]
fn incompatible_or_incomplete_mip_zero_leaves_upload_for_fallback() {
    let r = layout(1, 4, Dimension::Tex2d);
    let volume = layout(1, 4, Dimension::Tex3d);
    let tiled = vec![0; r.size.max(volume.size) as usize];
    let mut upload = vec![MaybeUninit::new(0xcd); 512 * 19];
    let mut p = part(0, 19, 512);
    assert!(cpu_mip0(&r, &[], &p, 268, &mut upload).is_none());
    assert!(cpu_mip0(&r, &tiled, &p, 267, &mut upload).is_none());
    assert!(cpu_mip0(&r, &tiled, &p, 268, &mut upload[..512 * 18 + 267]).is_none());
    assert!(cpu_mip0(&volume, &tiled, &p, 268, &mut upload).is_none());
    assert!(cpu_mip0(&r, &tiled, &part(0, 19, 267), 268, &mut upload).is_none());
    assert!(cpu_mip0(&r, &tiled, &part(0, 18, 512), 268, &mut upload).is_none());
    p.footprint.Footprint.Depth = 2;
    assert!(cpu_mip0(&r, &tiled, &p, 268, &mut upload).is_none());
    // SAFETY: the entire upload was initialized above.
    assert!(upload.iter().all(|b| unsafe { b.assume_init() } == 0xcd));
}
