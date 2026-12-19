//! One pair of full-resolution readbacks bracketing the live RCAS dispatch.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_FLOAT;
use windows::core::Interface;

use super::super::{FIRST, Params};
use crate::barriers::{self, ACCESS_COPY_SOURCE, LAYOUT_UNORDERED_ACCESS};
use crate::host::HostList;

struct Request {
    path: PathBuf,
    after: u64,
    seen: AtomicU64,
}

// At most one recording owns the request. A command list can be reset
// without submission. In that case dropping its callback releases the claim
// for the next eligible recording, without repeating the initial delay.
struct Claim<'a> {
    request: &'a Request,
    submitted: bool,
}

impl Request {
    fn claim(&self) -> Option<Claim<'_>> {
        let mut seen = self.seen.load(Relaxed);
        while seen <= self.after {
            match self
                .seen
                .compare_exchange_weak(seen, seen + 1, Relaxed, Relaxed)
            {
                Ok(_) => {
                    return (seen == self.after).then(|| Claim {
                        request: self,
                        submitted: false,
                    });
                }
                Err(next) => seen = next,
            }
        }
        None
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if !self.submitted {
            self.request.seen.store(self.request.after, Relaxed);
        }
    }
}

fn request() -> Option<&'static Request> {
    static REQUEST: OnceLock<Option<Request>> = OnceLock::new();
    REQUEST
        .get_or_init(|| {
            let path = PathBuf::from(std::env::var_os("LARP_REPLAY_CAPTURE")?);
            if !path.is_absolute()
                || path.extension().and_then(|v| v.to_str()) != Some("vkr")
                || !matches!(path.try_exists(), Ok(false))
            {
                tracing::warn!("RCAS replay requires an absolute path to a new .vkr file");
                return None;
            }
            let after = match std::env::var("LARP_REPLAY_AFTER") {
                Err(std::env::VarError::NotPresent) => 120,
                value => match value.ok().and_then(|v| v.trim().parse::<u32>().ok()) {
                    Some(n) => u64::from(n),
                    None => {
                        tracing::warn!("LARP_REPLAY_AFTER must be an unsigned dispatch count");
                        return None;
                    }
                },
            };
            Some(Request {
                path,
                after,
                seen: AtomicU64::new(0),
            })
        })
        .as_ref()
}

fn matches_texture(desc: D3D12_RESOURCE_DESC, params: &Params) -> bool {
    desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT
        && desc.Width == u64::from(params.width)
        && desc.Height == params.height
        && desc.DepthOrArraySize == 1
        && desc.MipLevels == 1
        && desc.SampleDesc.Count == 1
        && desc.SampleDesc.Quality == 0
}

struct Readback {
    buffer: ID3D12Resource,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
}

fn copy(list: &HostList, texture: &ID3D12Resource) -> Option<Readback> {
    let host = crate::host::host()?;
    let [to_copy, to_uav] =
        barriers::around(texture, FIRST, LAYOUT_UNORDERED_ACCESS, ACCESS_COPY_SOURCE);
    barriers::record_textures(&list.list, &[to_copy]);
    let copied = crate::capture::read_back(&host.device, &list.list, texture);
    barriers::record_textures(&list.list, &[to_uav]);
    let (buffer, footprint) = copied?;
    // The command survives a failed second allocation and may run again
    // after the first capture. Keep its resources until the recording resets.
    list.keep(texture);
    list.keep(&buffer);
    Some(Readback { buffer, footprint })
}

pub(in crate::sharpen) struct Pending {
    claim: Claim<'static>,
    params: Params,
    input: Readback,
}

pub(in crate::sharpen) fn begin(
    list: &HostList,
    src: &ID3D12Resource,
    output: &ID3D12Resource,
    params: &Params,
) -> Option<Pending> {
    let request = request()?;
    if request.seen.load(Relaxed) > request.after || src.as_raw() == output.as_raw() {
        return None;
    }
    super::image_len(params.width, params.height, params.strength).ok()?;
    // SAFETY: both resources belong to this live dispatch. The pass creates
    // the scratch texture as a separate committed resource.
    let (input, expected) = unsafe { (src.GetDesc(), output.GetDesc()) };
    if !matches_texture(input, params) || !matches_texture(expected, params) {
        static WARN: std::sync::Once = std::sync::Once::new();
        WARN.call_once(|| {
            tracing::warn!(
                ?input,
                ?expected,
                "RCAS replay needs matching single-mip RGBA16F textures"
            )
        });
        return None;
    }
    let mut claim = request.claim()?;
    let Some(input) = copy(list, src) else {
        claim.submitted = true; // Do not retry a failed allocation every frame.
        tracing::warn!("RCAS replay could not record the input readback");
        return None;
    };
    Some(Pending {
        claim,
        params: *params,
        input,
    })
}

// The recording ID changes at every reset. Publish only at submission, so
// abandoning an unsubmitted recording also frees both readbacks.
static SUBMITTED: OnceLock<(u64, Mutex<Option<(Pending, Readback)>>)> = OnceLock::new();

impl Pending {
    pub(in crate::sharpen) fn finish(mut self, list: &HostList, output: &ID3D12Resource) {
        let Some(expected) = copy(list, output) else {
            self.claim.submitted = true;
            tracing::warn!("RCAS replay could not record the output readback");
            return;
        };
        let id = list.id();
        let pair = Mutex::new(Some((self, expected)));
        list.defer_host(move || {
            if let Some((mut pending, expected)) =
                pair.lock().unwrap_or_else(|e| e.into_inner()).take()
            {
                pending.claim.submitted = true;
                let _ = SUBMITTED.set((id, Mutex::new(Some((pending, expected)))));
            }
        });
    }

    fn save(self, expected: Readback) -> Result<(), String> {
        let capture = super::Capture {
            width: self.params.width,
            height: self.params.height,
            strength: self.params.strength,
            input: self.input.read(&self.params)?,
            expected: expected.read(&self.params)?,
        };
        super::save_capture(&self.claim.request.path, capture)
    }
}

/// Called by the host after this list's fence, before it can be reused.
pub(crate) fn land(list: &HostList) {
    let Some((id, pair)) = SUBMITTED.get() else {
        return;
    };
    if *id != list.id() {
        return;
    }
    let Some((pending, expected)) = pair.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let Params {
        width,
        height,
        strength,
        ..
    } = pending.params;
    match pending.save(expected) {
        Ok(()) => tracing::info!(width, height, strength, "RCAS replay capture saved"),
        Err(reason) => tracing::warn!(%reason, "RCAS replay capture failed"),
    }
}

/// Copyable footprints can end at the last texel, before the final row's
/// pitch padding. Never map or read beyond that texel.
fn readback_lengths(
    params: &Params,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    capacity: u64,
) -> Result<(usize, usize), String> {
    let len = super::image_len(params.width, params.height, params.strength)?;
    let f = footprint.Footprint;
    let row = params.width as usize * 8;
    let pitch = row.next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT as usize);
    let padded = pitch * params.height as usize;
    let end = padded - pitch + row;
    if footprint.Offset != 0
        || f.Format != DXGI_FORMAT_R16G16B16A16_FLOAT
        || f.Width != params.width
        || f.Height != params.height
        || f.Depth != 1
        || f.RowPitch as usize != pitch
        || capacity < end as u64
        || capacity > padded as u64
    {
        return Err("invalid RGBA16F readback footprint".into());
    }
    Ok((len, end))
}

impl Readback {
    fn read(&self, params: &Params) -> Result<Vec<u8>, String> {
        // SAFETY: the host keeps this readback buffer alive through landing.
        let capacity = unsafe { self.buffer.GetDesc() }.Width;
        let (len, end) = readback_lengths(params, self.footprint, capacity)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(|e| e.to_string())?;
        let mut data = std::ptr::null_mut();
        let range = D3D12_RANGE { Begin: 0, End: end };
        // SAFETY: the GPU copy has completed. The validated footprint fits
        // the buffer, and only initialized texels enter the CPU slices.
        unsafe {
            self.buffer
                .Map(0, Some(&range), Some(&mut data))
                .map_err(|e| e.to_string())?;
            if !data.is_null() {
                let pitch = self.footprint.Footprint.RowPitch as usize;
                for y in 0..params.height as usize {
                    let row = data.cast::<u8>().add(y * pitch);
                    bytes.extend_from_slice(std::slice::from_raw_parts(
                        row,
                        params.width as usize * 8,
                    ));
                }
            }
            self.buffer.Unmap(0, Some(&D3D12_RANGE::default()));
        }
        if bytes.len() != len {
            return Err("incomplete RGBA16F readback".into());
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discard_rearms_only_unsubmitted_capture() {
        let request = Request {
            path: PathBuf::new(),
            after: 2,
            seen: AtomicU64::new(0),
        };
        assert!(request.claim().is_none());
        assert!(request.claim().is_none());
        let pending = request.claim().unwrap();
        assert!(request.claim().is_none());
        drop(pending);
        let mut retry = request.claim().unwrap();
        retry.submitted = true;
        drop(retry);
        assert!(request.claim().is_none());
    }

    #[test]
    fn readback_requires_a_whole_matching_texture_and_last_texel() {
        let params = Params {
            width: 33,
            height: 9,
            strength: 0.5,
            _pad: 0,
        };
        let mut desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            Width: 33,
            Height: 9,
            DepthOrArraySize: 1,
            MipLevels: 1,
            ..Default::default()
        };
        desc.SampleDesc.Count = 1;
        assert!(matches_texture(desc, &params));
        assert!(!matches_texture(
            D3D12_RESOURCE_DESC { Width: 34, ..desc },
            &params
        ));
        assert!(!matches_texture(
            D3D12_RESOURCE_DESC {
                MipLevels: 2,
                ..desc
            },
            &params
        ));
        assert!(!matches_texture(
            D3D12_RESOURCE_DESC {
                DepthOrArraySize: 2,
                ..desc
            },
            &params
        ));
        desc.SampleDesc.Count = 2;
        assert!(!matches_texture(desc, &params));

        let mut fp = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                Width: 33,
                Height: 9,
                Depth: 1,
                RowPitch: 512,
            },
        };
        let end = 8 * 512 + 33 * 8;
        assert_eq!(
            readback_lengths(&params, fp, end).unwrap(),
            (9 * 33 * 8, end as usize)
        );
        assert!(readback_lengths(&params, fp, end - 1).is_err());
        assert!(readback_lengths(&params, fp, u64::MAX).is_err());
        fp.Offset = 512;
        assert!(readback_lengths(&params, fp, end).is_err());
        fp.Offset = 0;
        fp.Footprint.RowPitch = 256;
        assert!(readback_lengths(&params, fp, end).is_err());
    }
}
