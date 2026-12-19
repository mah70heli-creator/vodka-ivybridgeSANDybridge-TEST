//! One private direct queue, with no dependency on the running title or its host.

use anyhow::{Context, Result, ensure};
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, Owned};

use super::super::{Mode, Params, Pass, usable};
use super::Capture;
use crate::host::transition;

const FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;
const STAMP_BYTES: usize = 2 * size_of::<u64>();

pub(super) struct Engine {
    frequency: u64,
    // Taken permanently if a submission cannot be retired safely.
    gpu: Option<Gpu>,
}

struct Gpu {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    list: ID3D12GraphicsCommandList,
    allocator: ID3D12CommandAllocator,
    fence: ID3D12Fence,
    event: Owned<HANDLE>,
    serial: u64,
    pass: Pass,
    pipelines: Vec<ID3D12PipelineState>,
    params: Params,
    src: ID3D12Resource,
    poison: ID3D12Resource,
    output: ID3D12Resource,
    queries: ID3D12QueryHeap,
    readback: ID3D12Resource,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    stamp_offset: usize,
}

impl Engine {
    pub(super) fn new(
        device: &ID3D12Device,
        capture: &Capture,
        codes: &[&[u8]],
    ) -> Result<Self, String> {
        Self::create(device, capture, codes).map_err(|e| format!("replay setup: {e:#}"))
    }

    fn create(device: &ID3D12Device, capture: &Capture, codes: &[&[u8]]) -> Result<Self> {
        let (width, height) = (capture.width, capture.height);
        let size = super::image_len(width, height, capture.strength).map_err(anyhow::Error::msg)?;
        let row = width as usize * 8;
        ensure!(
            capture.input.len() == size && capture.expected.len() == size,
            "invalid RGBA16F data"
        );
        ensure!(!codes.is_empty(), "missing replay shaders");
        ensure!(
            usable(device, FORMAT, Mode::Rcas),
            "RGBA16F shader load or UAV store unsupported"
        );
        let pass = Pass::new(device).context("sharpen root signature and views")?;
        let pipelines = codes
            .iter()
            .enumerate()
            .map(|(i, code)| {
                Pass::pipeline_from_code(&pass.root, device, code)
                    .with_context(|| format!("shader {i} PSO"))
            })
            .collect::<Result<Vec<_>>>()?;
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(width),
            Height: height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: FORMAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let texture = || {
            resource(
                device,
                D3D12_HEAP_TYPE_DEFAULT,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )
        };
        let src = texture().context("input texture")?;
        let poison = texture().context("reset texture")?;
        let output = texture().context("output texture")?;
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut bytes = 0;
        // SAFETY: one valid subresource and storage for its layout and size.
        unsafe {
            device.GetCopyableFootprints(
                &desc,
                0,
                1,
                0,
                Some(&mut footprint),
                None,
                None,
                Some(&mut bytes),
            );
        }
        let pitch = footprint.Footprint.RowPitch as usize;
        let stamp_offset = pitch
            .checked_mul(height as usize)
            .context("footprint overflow")?;
        ensure!(
            footprint.Offset == 0
                && pitch == row.next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT as usize)
                && bytes <= stamp_offset as u64
                && bytes >= (stamp_offset - pitch + row) as u64,
            "invalid RGBA16F copy footprint"
        );
        let buffer = |len| D3D12_RESOURCE_DESC {
            Flags: D3D12_RESOURCE_FLAG_NONE,
            ..crate::poolheap::buffer_desc(len)
        };
        let readback = resource(
            device,
            D3D12_HEAP_TYPE_READBACK,
            &buffer((stamp_offset + STAMP_BYTES) as u64),
            D3D12_RESOURCE_STATE_COPY_DEST,
        )
        .context("readback buffer")?;
        let upload = resource(
            device,
            D3D12_HEAP_TYPE_UPLOAD,
            &buffer(stamp_offset as u64),
            D3D12_RESOURCE_STATE_GENERIC_READ,
        )
        .context("upload buffer")?;

        // SAFETY: all objects belong to the same device. CreateCommandList
        // opens the first recording and the event is private and auto-reset.
        let mut engine = unsafe {
            let direct = D3D12_COMMAND_LIST_TYPE_DIRECT;
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: direct,
                    ..Default::default()
                })?;
            let frequency = queue
                .GetTimestampFrequency()
                .context("timestamp frequency")?;
            ensure!(frequency > 0, "zero GPU timestamp frequency");
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(direct)?;
            let mut queries = None;
            device.CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                    Count: 2,
                    NodeMask: 0,
                },
                &mut queries,
            )?;
            let gpu = Gpu {
                device: device.clone(),
                queue,
                list: device.CreateCommandList(0, direct, &allocator, None)?,
                allocator,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                event: Owned::new(CreateEventW(None, false, false, None)?),
                serial: 0,
                pass,
                pipelines,
                params: Params {
                    width,
                    height,
                    strength: capture.strength,
                    _pad: 0,
                },
                src,
                poison,
                output,
                queries: queries.context("missing timestamp heap")?,
                readback,
                footprint,
                stamp_offset,
            };
            Self {
                frequency,
                gpu: Some(gpu),
            }
        };

        // Reuse one staging allocation. Keep the reset image on the GPU so
        // timed samples never depend on a second full-frame PCIe upload.
        for (data, reset) in [(&capture.input, false), (&capture.expected, true)] {
            let gpu = engine.gpu.as_ref().context("queue unavailable")?;
            if reset {
                gpu.reopen()?;
            }
            let mut ptr = std::ptr::null_mut();
            // SAFETY: the previous upload has retired. The buffer contains
            // height complete pitched rows and Map returns its base address.
            unsafe {
                upload.Map(0, Some(&D3D12_RANGE::default()), Some(&mut ptr))?;
                ensure!(!ptr.is_null(), "upload Map returned no memory");
                let dst = std::slice::from_raw_parts_mut(ptr.cast::<u8>(), stamp_offset);
                pack(dst, pitch, data, row, reset);
                upload.Unmap(0, None);
                let (tex, state) = if reset {
                    (&gpu.poison, D3D12_RESOURCE_STATE_COPY_SOURCE)
                } else {
                    (&gpu.src, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE)
                };
                gpu.list.CopyTextureRegion(
                    &location(tex, None),
                    0,
                    0,
                    0,
                    &location(&upload, Some(footprint)),
                    None,
                );
                gpu.list
                    .ResourceBarrier(&[transition(tex, D3D12_RESOURCE_STATE_COPY_DEST, state)]);
            }
            engine.submit(Some(upload.clone()))?;
        }
        Ok(engine)
    }

    pub(super) fn frequency(&self) -> u64 {
        self.frequency
    }

    pub(super) fn run(&mut self, variant: usize) -> Result<(u64, Vec<u8>), String> {
        self.sample(variant, true)
            .map_err(|e| format!("replay variant {variant}: {e:#}"))
    }

    pub(super) fn run_timed(&mut self, variant: usize) -> Result<u64, String> {
        self.sample(variant, false)
            .map(|(ticks, _)| ticks)
            .map_err(|e| format!("replay variant {variant}: {e:#}"))
    }

    fn sample(&mut self, variant: usize, verify: bool) -> Result<(u64, Vec<u8>)> {
        let gpu = self.gpu.as_ref().context("queue unavailable")?;
        let pipeline = gpu.pipelines.get(variant).context("unknown shader")?;
        gpu.reopen()?;
        let list = &gpu.list;
        let dst = &gpu.output;
        let copy_dst = D3D12_RESOURCE_STATE_COPY_DEST;
        let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let copy_src = D3D12_RESOURCE_STATE_COPY_SOURCE;
        // SAFETY: the preceding fence protects allocator and slot zero. Each
        // path leaves the destination ready for the next reset. Only Dispatch
        // falls between the two EndQuery calls inside the production helper.
        unsafe {
            list.CopyResource(dst, &gpu.poison);
            list.ResourceBarrier(&[transition(dst, copy_dst, uav)]);
            gpu.pass.dispatch(
                &gpu.device,
                list,
                pipeline,
                &gpu.src,
                dst,
                FORMAT,
                0,
                &gpu.params,
                None,
                Some(&gpu.queries),
            );
            list.ResolveQueryData(
                &gpu.queries,
                D3D12_QUERY_TYPE_TIMESTAMP,
                0,
                2,
                &gpu.readback,
                gpu.stamp_offset as u64,
            );
            if verify {
                list.ResourceBarrier(&[transition(dst, uav, copy_src)]);
                list.CopyTextureRegion(
                    &location(&gpu.readback, Some(gpu.footprint)),
                    0,
                    0,
                    0,
                    &location(dst, None),
                    None,
                );
                list.ResourceBarrier(&[transition(dst, copy_src, copy_dst)]);
            } else {
                list.ResourceBarrier(&[transition(dst, uav, copy_dst)]);
            }
        }
        self.submit(None)?;
        self.gpu.as_ref().context("queue unavailable")?.read(verify)
    }

    fn submit(&mut self, upload: Option<ID3D12Resource>) -> Result<()> {
        let gpu = self.gpu.as_mut().context("queue unavailable")?;
        // SAFETY: the engine has exactly one currently open list and never
        // resets or reuses it until this submission is complete.
        unsafe { gpu.list.Close() }.context("command list Close")?;
        let list = gpu.list.cast::<ID3D12CommandList>()?;
        gpu.serial += 1;
        // SAFETY: all referenced resources live in gpu or upload.
        unsafe { gpu.queue.ExecuteCommandLists(&[Some(list)]) };
        if let Err(error) = gpu.wait() {
            // D3D12 does not retain the objects referenced by a command list.
            // A bounded wait can fail while they are still in use. Quarantine
            // this failed queue until process exit unless the device is gone.
            let removed = unsafe { gpu.device.GetDeviceRemovedReason() }.is_err();
            let failed = self.gpu.take();
            if !removed {
                std::mem::forget((failed, upload));
            }
            return Err(error);
        }
        Ok(())
    }
}

impl Gpu {
    fn reopen(&self) -> Result<()> {
        // SAFETY: the previous use was closed and fenced on this private queue.
        unsafe {
            self.allocator.Reset().context("allocator Reset")?;
            self.list.Reset(&self.allocator, None).context("list Reset")
        }
    }

    fn wait(&self) -> Result<()> {
        // SAFETY: the fence and its auto-reset event are exclusive to this
        // queue. Device removal can also signal the event with value UINT64_MAX.
        unsafe {
            self.queue
                .Signal(&self.fence, self.serial)
                .context("queue Signal")?;
            self.fence
                .SetEventOnCompletion(self.serial, *self.event)
                .context("fence event")?;
            let status = WaitForSingleObject(*self.event, 30_000);
            self.device
                .GetDeviceRemovedReason()
                .context("device removed")?;
            ensure!(
                status != WAIT_TIMEOUT,
                "replay fence timed out after 30 seconds"
            );
            ensure!(
                status == WAIT_OBJECT_0,
                "fence wait failed ({:#x})",
                status.0
            );
            let completed = self.fence.GetCompletedValue();
            ensure!(
                completed == self.serial,
                "unexpected fence value {completed}"
            );
        }
        Ok(())
    }

    fn read(&self, verify: bool) -> Result<(u64, Vec<u8>)> {
        let range = D3D12_RANGE {
            Begin: if verify { 0 } else { self.stamp_offset },
            End: self.stamp_offset + STAMP_BYTES,
        };
        let mut ptr = std::ptr::null_mut();
        let mut output = Vec::new();
        let row = self.params.width as usize * 8;
        if verify {
            output
                .try_reserve_exact(row * self.params.height as usize)
                .context("output image")?;
        }
        // SAFETY: the queue fence retired both timestamps and any image
        // copy. Map returns the buffer base even with a nonzero read range.
        let [start, end] = unsafe {
            self.readback
                .Map(0, Some(&range), Some(&mut ptr))
                .context("map readback")?;
            ensure!(!ptr.is_null(), "readback Map returned no memory");
            let base = ptr.cast::<u8>();
            let stamps = base
                .add(self.stamp_offset)
                .cast::<[u64; 2]>()
                .read_unaligned();
            if verify {
                let pitch = self.footprint.Footprint.RowPitch as usize;
                for y in 0..self.params.height as usize {
                    output.extend_from_slice(std::slice::from_raw_parts(base.add(y * pitch), row));
                }
            }
            self.readback.Unmap(0, Some(&D3D12_RANGE::default()));
            stamps
        };
        ensure!(end > start, "invalid GPU timestamps {start}..{end}");
        Ok((end - start, output))
    }
}

fn resource(
    device: &ID3D12Device,
    kind: D3D12_HEAP_TYPE,
    desc: &D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: kind,
        ..Default::default()
    };
    let mut out = None;
    // SAFETY: valid heap, state and descriptor, with storage for the new resource.
    unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut out)
    }?;
    out.context("missing committed resource")
}

fn location(
    resource: &ID3D12Resource,
    footprint: Option<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
) -> D3D12_TEXTURE_COPY_LOCATION {
    let (kind, location) = match footprint {
        Some(fp) => (
            D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: fp,
            },
        ),
        None => (
            D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        ),
    };
    D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed COM pointer, kept alive until the list retires.
        pResource: unsafe { std::mem::transmute_copy(resource) },
        Type: kind,
        Anonymous: location,
    }
}

fn pack(dst: &mut [u8], pitch: usize, tight: &[u8], row: usize, reset: bool) {
    for (to, from) in dst.chunks_exact_mut(pitch).zip(tight.chunks_exact(row)) {
        if reset {
            // Any untouched byte differs from the reference, even in a
            // constant image or after a previous correct shader variant.
            for (out, &byte) in to.iter_mut().zip(from) {
                *out = !byte;
            }
        } else {
            to[..row].copy_from_slice(from);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::pack;

    #[test]
    fn odd_rows_preserve_padding_and_poison_every_reference_byte() {
        let tight: Vec<u8> = (0..=255).cycle().take(33 * 8 * 3).collect();
        let mut padded = vec![0x77; 512 * 3];
        for reset in [false, true] {
            pack(&mut padded, 512, &tight, 33 * 8, reset);
            for (dst, src) in padded.chunks_exact(512).zip(tight.chunks_exact(33 * 8)) {
                for (&a, &b) in dst.iter().zip(src) {
                    assert_eq!(a, if reset { !b } else { b });
                }
                assert!(dst[src.len()..].iter().all(|&v| v == 0x77));
            }
        }
    }
}
