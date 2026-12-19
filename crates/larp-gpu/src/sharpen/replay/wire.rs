//! Version 1 is one complete RCAS dispatch. Its ABI fixes root constants b0,
//! t0 and u0 in space 0, a single RGBA16F mip, and a write-only output.
//! It cannot describe a generic game dispatch. Never infer missing bindings.
use super::{Capture, GROUP_DIM, image_len};
use std::io::{Read, Write};
use std::path::Path;

const MAGIC: &[u8; 8] = b"VKRCAS01";
const MAX_CODE: usize = 1024 * 1024;
const MAX_FILE: usize = 2 * 4096 * 2160 * 8 + 2 * MAX_CODE + 128;
const FORMAT: u32 = 10; // DXGI_FORMAT_R16G16B16A16_FLOAT

pub(super) struct Pipeline {
    pub signature: Vec<u8>,
    pub shader: Vec<u8>,
}

pub(super) struct Snapshot {
    pub pass: Capture,
    pub pipeline: Pipeline,
    pub hash: blake3::Hash,
}

fn encode(pass: &Capture, pipeline: &Pipeline) -> Result<Vec<u8>, String> {
    let len = image_len(pass.width, pass.height, pass.strength)?;
    if pass.input.len() != len || pass.expected.len() != len {
        return Err("incomplete texture in RCAS capture".into());
    }
    if [&pipeline.signature, &pipeline.shader]
        .iter()
        .any(|v| !(1..=MAX_CODE).contains(&v.len()))
    {
        return Err("invalid pipeline in RCAS capture".into());
    }
    let mut out =
        Vec::with_capacity(128 + len * 2 + pipeline.signature.len() + pipeline.shader.len());
    out.extend(MAGIC);
    for word in [
        pass.width,
        pass.height,
        pass.strength.to_bits(),
        0,
        FORMAT,
        pass.width.div_ceil(GROUP_DIM),
        pass.height.div_ceil(GROUP_DIM),
        1,
        pipeline.signature.len() as u32,
        pipeline.shader.len() as u32,
        len as u32,
        len as u32,
    ] {
        out.extend(word.to_le_bytes());
    }
    out.extend_from_slice(&pipeline.signature);
    out.extend_from_slice(&pipeline.shader);
    out.extend_from_slice(&pass.input);
    out.extend_from_slice(&pass.expected);
    let digest = blake3::hash(&out);
    out.extend(digest.as_bytes());
    Ok(out)
}

pub(super) fn save(path: &Path, pass: &Capture, pipeline: &Pipeline) -> Result<(), String> {
    if path.extension().and_then(|v| v.to_str()) != Some("vkr") {
        return Err("capture requires a private .vkr file".into());
    }
    let bytes = encode(pass, pipeline)?;
    let mut file = std::fs::File::create_new(path).map_err(|e| e.to_string())?;
    file.write_all(&bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())
}

pub(super) fn load(path: &Path) -> Result<Snapshot, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    if size > MAX_FILE as u64 {
        return Err("capture exceeds the version 1 limit".into());
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(MAX_FILE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    decode(&bytes)
}

fn decode(bytes: &[u8]) -> Result<Snapshot, String> {
    const HEADER: usize = 8 + 12 * 4;
    if !(HEADER + 32..=MAX_FILE).contains(&bytes.len()) || !bytes.starts_with(MAGIC) {
        return Err("unsupported or truncated replay capture".into());
    }
    let (body, digest) = bytes.split_at(bytes.len() - 32);
    let hash = blake3::hash(body);
    if hash.as_bytes() != digest {
        return Err("replay checksum mismatch".into());
    }
    let words: [u32; 12] = std::array::from_fn(|i| {
        u32::from_le_bytes(body[8 + i * 4..12 + i * 4].try_into().unwrap())
    });
    let [
        width,
        height,
        strength,
        pad,
        format,
        gx,
        gy,
        gz,
        root,
        code,
        src,
        dst,
    ] = words;
    let strength = f32::from_bits(strength);
    let len = image_len(width, height, strength)?;
    if pad != 0
        || format != FORMAT
        || gx != width.div_ceil(GROUP_DIM)
        || gy != height.div_ceil(GROUP_DIM)
        || gz != 1
        || src as usize != len
        || dst as usize != len
        || !(1..=MAX_CODE).contains(&(root as usize))
        || !(1..=MAX_CODE).contains(&(code as usize))
        || body.len() != HEADER + root as usize + code as usize + 2 * len
    {
        return Err("unsupported binding, dispatch or incomplete capture".into());
    }
    let (signature, rest) = body[HEADER..].split_at(root as usize);
    let (shader, images) = rest.split_at(code as usize);
    let (input, expected) = images.split_at(len);
    Ok(Snapshot {
        pass: Capture {
            width,
            height,
            strength,
            input: input.to_vec(),
            expected: expected.to_vec(),
        },
        pipeline: Pipeline {
            signature: signature.to_vec(),
            shader: shader.to_vec(),
        },
        hash,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_incomplete_stale_or_differently_bound_snapshots() {
        let mut pass = Capture {
            width: 9,
            height: 8,
            strength: 0.5,
            input: vec![7; 576],
            expected: vec![9; 576],
        };
        let pipeline = Pipeline {
            signature: vec![1; 24],
            shader: vec![2; 43],
        };
        let bytes = encode(&pass, &pipeline).unwrap();
        let result = decode(&bytes).unwrap();
        assert_eq!(result.pass.expected, pass.expected);
        assert_eq!(result.pass.input, pass.input);
        assert_eq!(result.pipeline.signature, pipeline.signature);
        assert_eq!(result.pipeline.shader, pipeline.shader);
        for end in [0, 8, 87, 89, bytes.len() - 1] {
            assert!(decode(&bytes[..end]).is_err());
        }
        let mut broken = bytes.clone();
        broken[124] ^= 1;
        assert!(decode(&broken).is_err());
        for (word, invalid) in [
            (0, 0u32),
            (1, u32::MAX),
            (2, f32::NAN.to_bits()),
            (3, 1),
            (4, 28),
            (5, 1),
            (6, 2),
            (7, 0),
            (8, 0),
            (9, u32::MAX),
            (10, 4),
            (11, 0),
        ] {
            let mut changed = bytes[..bytes.len() - 32].to_vec();
            changed[8 + 4 * word..12 + 4 * word].copy_from_slice(&invalid.to_le_bytes());
            let digest = blake3::hash(&changed);
            changed.extend(digest.as_bytes());
            assert!(decode(&changed).is_err(), "word {word}");
        }
        pass.expected.pop();
        assert!(encode(&pass, &pipeline).is_err());
    }
}
