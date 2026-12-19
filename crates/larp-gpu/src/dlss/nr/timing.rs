//! Sparse local GPU timestamps, adapted from somacoder's VODKA #272.
//! One sample at a time. A delayed list can only postpone the next sample.
use super::{Host, ID3D12GraphicsCommandList};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_QUERY_HEAP_DESC, D3D12_QUERY_HEAP_TYPE_TIMESTAMP, D3D12_QUERY_TYPE_TIMESTAMP,
    D3D12_RANGE, ID3D12QueryHeap, ID3D12Resource,
};

fn due(evaluated: u64, debug: bool) -> bool {
    debug && evaluated.is_multiple_of(300)
}

fn completed(pending: &mut Option<(u64, u64)>, finished: u64) -> Option<u64> {
    let (fence, serial) = (*pending)?;
    if finished < fence || finished == u64::MAX {
        return None;
    }
    *pending = None;
    Some(serial)
}

fn durations(ticks: [u64; 4], hz: u64) -> Option<(f64, f64)> {
    if hz == 0 || !ticks.is_sorted() || ticks[0] == ticks[3] {
        return None;
    }
    let us = |ticks: u64| ticks as f64 * 1_000_000.0 / hz as f64;
    Some((us(ticks[2] - ticks[1]), us(ticks[3] - ticks[0])))
}

pub(super) struct Timer {
    heap: ID3D12QueryHeap,
    readback: ID3D12Resource,
    hz: u64,
    pending: Option<(u64, u64)>,
}

impl Timer {
    pub(super) fn new(host: &Host) -> Option<Self> {
        if !tracing::enabled!(tracing::Level::DEBUG) {
            return None;
        }
        let hz = host.graphics_timestamp_frequency()?;
        let desc = D3D12_QUERY_HEAP_DESC {
            Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
            Count: 4,
            NodeMask: 0,
        };
        let mut heap = None;
        // SAFETY: a fixed-size timestamp heap owned by the NR session.
        unsafe { host.device.CreateQueryHeap(&desc, &mut heap) }.ok()?;
        Some(Self {
            heap: heap?,
            readback: host.read_back_buffer(crate::hostmem::Pool::FrameGen, 32)?,
            hz,
            pending: None,
        })
    }

    pub(super) fn sample(&self, evaluated: u64) -> bool {
        self.pending.is_none() && due(evaluated, tracing::enabled!(tracing::Level::DEBUG))
    }

    pub(super) fn mark(&self, list: &ID3D12GraphicsCommandList, index: u32) {
        // SAFETY: the open list records four ordered timestamps. No other
        // list can touch this heap until the submission's fence passes.
        unsafe {
            list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, index);
            if index == 3 {
                list.ResolveQueryData(
                    &self.heap,
                    D3D12_QUERY_TYPE_TIMESTAMP,
                    0,
                    4,
                    &self.readback,
                    0,
                );
            }
        }
    }

    pub(super) fn submitted(&mut self, fence: u64, serial: u64) {
        self.pending = Some((fence, serial));
    }

    pub(super) fn reap(&mut self, finished: u64) {
        let Some(serial) = completed(&mut self.pending, finished) else {
            return;
        };
        let range = D3D12_RANGE { Begin: 0, End: 32 };
        let mut data = std::ptr::null_mut();
        // SAFETY: the resolve has completed and the buffer holds four u64s.
        let ticks = unsafe {
            if self.readback.Map(0, Some(&range), Some(&mut data)).is_err() || data.is_null() {
                return;
            }
            let ticks = data.cast::<[u64; 4]>().read_unaligned();
            self.readback.Unmap(0, Some(&D3D12_RANGE::default()));
            ticks
        };
        if let Some((gpu_eval_us, gpu_pass_us)) = durations(ticks, self.hz) {
            tracing::debug!(
                serial,
                gpu_eval_us,
                gpu_pass_us,
                "DLSS neural rendering: GPU timing"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_samples_wait_for_valid_completed_timestamps() {
        assert_eq!(
            (0..1200).filter(|i| due(*i, true)).collect::<Vec<_>>(),
            [0, 300, 600, 900]
        );
        assert!(!(0..1200).any(|i| due(i, false)));
        let mut pending = Some((5, 17));
        assert_eq!(completed(&mut pending, 4), None);
        assert_eq!(completed(&mut pending, u64::MAX), None);
        assert_eq!(completed(&mut pending, 5), Some(17));
        assert_eq!(completed(&mut pending, 6), None);
        assert_eq!(durations([1, 2, 5, 7], 1_000_000), Some((3.0, 6.0)));
        assert_eq!(durations([1, 3, 2, 7], 1), None);
        assert_eq!(durations([0; 4], 1), None);
        assert_eq!(durations([1, 2, 5, 7], 0), None);
    }
}
