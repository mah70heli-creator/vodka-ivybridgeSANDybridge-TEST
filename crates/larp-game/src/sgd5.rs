//! `SGD5`: the engine's shader file. Each record holds one shader container,
//! deflate-packed. The header tables are not decoded yet, so records are
//! found by their marker and cross-checked by their sizes:
//!
//! ```text
//! u8 name length (with NUL), name, NUL, u8 kind,
//! u32 n, u32 0x000DDCE7, u32 n, u32 unpacked size, raw deflate (n - 12 bytes)
//! ```

pub const MAGIC: &[u8; 4] = b"SGD5";
const MARKER: [u8; 4] = 0x000D_DCE7_u32.to_le_bytes();
/// Containers are at most a few MiB; refuse to allocate for absurd sizes.
const MAX_UNPACKED: usize = 64 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record<'a> {
    /// Offset of the marker in the file.
    pub offset: usize,
    /// Like `PS_<name>_<hash>_Wrapped`; `None` if the bytes before the
    /// record do not read as one.
    pub name: Option<&'a str>,
    /// Record type, meaning unknown (0x32 most shaders, 0x41 mesh shaders
    /// and some material families, 0x3c compute, 0x40, 0x42).
    pub kind: u8,
    packed: &'a [u8],
    unpacked_size: usize,
}

impl Record<'_> {
    /// The container, or `None` if the stream is corrupt.
    pub fn unpack(&self) -> Option<Vec<u8>> {
        self.unpack_with(&mut zlib_rs::Inflate::new(false, 15))
    }

    fn unpack_with(&self, state: &mut zlib_rs::Inflate) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let (mut in_pos, mut out_pos) = (0usize, 0usize);
        loop {
            if out_pos == self.unpacked_size {
                let mut extra = [0u8; 1];
                let status = state
                    .decompress(
                        &self.packed[in_pos..],
                        &mut extra,
                        zlib_rs::InflateFlush::NoFlush,
                    )
                    .ok()?;
                return (status == zlib_rs::Status::StreamEnd
                    && state.total_out() as usize == self.unpacked_size)
                    .then_some(out);
            }
            if out_pos == out.len() {
                let next_len = if out.is_empty() {
                    self.unpacked_size
                        .min(self.packed.len().saturating_mul(4).max(4096))
                } else {
                    out.len().saturating_mul(2).min(self.unpacked_size)
                };
                // The preparation queue charges capacity, not length. Avoid
                // doubling past the declared size on the last growth step.
                out.reserve_exact(next_len - out_pos);
                out.resize(next_len, 0);
            }
            let status = state
                .decompress(
                    &self.packed[in_pos..],
                    &mut out[out_pos..],
                    zlib_rs::InflateFlush::NoFlush,
                )
                .ok()?;
            let next_in = state.total_in() as usize;
            let next_out = state.total_out() as usize;
            match status {
                zlib_rs::Status::StreamEnd => {
                    out.truncate(next_out);
                    return (next_out == self.unpacked_size).then_some(out);
                }
                zlib_rs::Status::Ok if next_in != in_pos || next_out != out_pos => {
                    in_pos = next_in;
                    out_pos = next_out;
                }
                zlib_rs::Status::Ok | zlib_rs::Status::BufError => return None,
            }
        }
    }
}

/// An SGD5 file, or a file holding one (an archive: records are found by
/// their marker, so no index is needed).
pub fn is_sgd5(file: &[u8]) -> bool {
    memchr::memmem::find(file, MAGIC).is_some()
}

/// Every record in an SGD5 file, in file order.
pub fn records(file: &[u8]) -> impl Iterator<Item = Record<'_>> {
    memchr::memmem::find_iter(file, &MARKER).filter_map(|at| record(file, at))
}

/// Decode the complete records in a scan window in order, skipping corrupt
/// streams. Reuse the decoder allocation, never the previous dictionary.
pub fn unpacked(file: &[u8]) -> impl Iterator<Item = Vec<u8>> {
    let mut decoder = None;
    records(file).filter_map(move |record| {
        let state = decoder.get_or_insert_with(|| zlib_rs::Inflate::new(false, 15));
        let bytes = record.unpack_with(state);
        state.reset(false);
        bytes
    })
}

/// Offsets of the record markers and their declared lengths, measured from
/// each marker. The body may continue past the end of this input window.
pub fn record_headers(file: &[u8]) -> impl Iterator<Item = (usize, usize)> {
    memchr::memmem::find_iter(file, &MARKER).filter_map(|at| {
        let (size, _) = header(file, at)?;
        Some((at, size))
    })
}

fn header(file: &[u8], at: usize) -> Option<(usize, usize)> {
    let u32_at = |o: usize| {
        file.get(o..o + 4)
            .map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")) as usize)
    };
    let n = u32_at(at.checked_sub(4)?)?;
    let unpacked_size = u32_at(at + 8)?;
    if at < 6 || u32_at(at + 4)? != n || n < 12 || unpacked_size > MAX_UNPACKED {
        return None;
    }
    Some((n, unpacked_size))
}

fn record(file: &[u8], at: usize) -> Option<Record<'_>> {
    let (n, unpacked_size) = header(file, at)?;
    let nul = at - 6;
    Some(Record {
        offset: at,
        name: (file[nul] == 0).then(|| name_before(file, nul)).flatten(),
        kind: file[at - 5],
        packed: file.get(at + 12..at + n)?,
        unpacked_size,
    })
}

/// The printable name that ends at `nul` and follows its length byte.
fn name_before(file: &[u8], nul: usize) -> Option<&str> {
    let run = file[..nul]
        .iter()
        .rposition(|b| !b.is_ascii_graphic())
        .map_or(0, |p| p + 1);
    // From 32 characters on, the length byte is printable too.
    (run.saturating_sub(1)..nul)
        .find(|&l| usize::from(file[l]) == nul - l)
        .and_then(|l| std::str::from_utf8(&file[l + 1..nul]).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn append(file: &mut Vec<u8>, size: u32, packed: &[u8]) {
        let n = (12 + packed.len() as u32).to_le_bytes();
        file.extend_from_slice(&[0, 0x32]);
        file.extend_from_slice(&n);
        file.extend_from_slice(&MARKER);
        file.extend_from_slice(&n);
        file.extend_from_slice(&size.to_le_bytes());
        file.extend_from_slice(packed);
    }

    #[test]
    fn unpacked_starts_each_stream_with_an_empty_window_even_after_errors() {
        // Raw DEFLATE of 8193 'A's. Forces growth past both 4 and 8 KiB.
        let run = [
            0xed, 0xc1, 0x01, 0x0d, 0, 0, 0, 0xc2, 0xa0, 0x6c, 0xef, 0x5f, 0xca, 0x1c, 0x6e, 0x40,
            1, 0, 0, 0, 0, 0, 0, 0, 0xf7, 6,
        ];
        let mut file = MAGIC.to_vec();
        append(&mut file, 8193, &run);
        // A back-reference requiring a preset dictionary must fail here.
        append(&mut file, 15, &[0x43, 3, 0]);
        append(&mut file, 8192, &run);
        append(&mut file, 8194, &run);
        append(&mut file, 8193, &run[..20]);
        append(&mut file, 0, &[3, 0]);
        append(&mut file, 8193, &run);

        let expected = [vec![b'A'; 8193], Vec::new(), vec![b'A'; 8193]];
        let decoded: Vec<_> = unpacked(&file).collect();
        assert_eq!(decoded, expected);
        // Growing by one byte beyond 8 KiB used to charge the queue 16 KiB.
        assert!(decoded[0].capacity() < 16 * 1024);
        assert!(records(&file).filter_map(|r| r.unpack()).eq(expected));
    }
}
