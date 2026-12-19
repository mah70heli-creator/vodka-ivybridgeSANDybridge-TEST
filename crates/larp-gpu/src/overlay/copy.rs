//! Upload each redraw once, then blend the same texture on every present.

use std::mem::MaybeUninit;
use std::sync::{Arc, Mutex, Weak};
use std::sync::atomic::{AtomicU8, Ordering};
use larp_overlay::Picture;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::{PanelPosition, blend};
use super::fit::{Fit, Room};
use super::places::{Job, Place, PLACES};
use crate::host::{Host, transition};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Output {
    pub size: (u32, u32),
    pub percent: u32,
    pub position: PanelPosition,
    pub opacity: u32,
}

impl Output {
    fn new(place: Place, size: (u32, u32)) -> Self {
        let (percent, position) = match place {
            Place::Corner => (super::panel_scale(), super::panel_position()),
            Place::Middle => (super::menu_scale(), PanelPosition::TopLeft),
            _ => (100, PanelPosition::TopLeft),
        };
        Self { size, percent, position, opacity: super::overlay_opacity() }
    }
}

struct Buffer {
    upload: ID3D12Resource,
    mapped: usize,
    texture: ID3D12Resource,
    view: blend::View<'static>,
}

#[derive(Default)]
pub(super) struct Pool {
    size: (u32, u32),
    free: Vec<Buffer>,
}

impl Buffer {
    fn new(host: &Host, size: (u32, u32), bytes: usize) -> Option<Self> {
        let (upload, data) = host.upload_buffer(crate::hostmem::Pool::Upload, bytes as u64)?;
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size.0), Height: size.1, DepthOrArraySize: 1, MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        let mut texture = None;
        // SAFETY: a typed, single-sample texture. New and retired textures
        // have the same rest state, even if their first list was discarded.
        unsafe {
            host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, None, &mut texture).ok()?;
        }
        let texture = texture?;
        crate::hostmem::committed(crate::hostmem::Pool::Textures, &heap, &texture);
        let view = blend::pass(&host.device)?.view(&host.device, &texture)?;
        Some(Self { upload, mapped: data as usize, texture, view })
    }
}

// A second recorder must never read a texture whose upload might still
// be cancelled. Both submitters use the same ordered graphics queue.
#[derive(Default)]
struct Upload(AtomicU8);

impl Upload {
    const FRESH: u8 = 0;
    const RECORDING: u8 = 1;
    const READY: u8 = 2;

    fn begin(&self) -> Option<bool> {
        match self.0.compare_exchange(Self::FRESH, Self::RECORDING, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Some(true),
            Err(Self::READY) => Some(false),
            _ => None,
        }
    }

    fn finish(&self, submitted: bool) {
        self.0.store(if submitted { Self::READY } else { Self::FRESH }, Ordering::Release);
    }
}

/// Each present retains its own Arc until retirement. Only the last
/// reference may recycle the upload, texture and descriptor together.
pub(super) struct Prepared {
    buffer: Option<Buffer>,
    pool: Weak<Mutex<Pool>>,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    upload: Upload,
    fit: Fit,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        let Some(pool) = self.pool.upgrade() else { return };
        let f = self.footprint.Footprint;
        let mut pool = pool.lock().unwrap_or_else(|e| e.into_inner());
        if pool.size == (f.Width, f.Height) && pool.free.len() < 2 {
            pool.free.push(self.buffer.take().unwrap());
        }
    }
}

fn write(picture: &Picture, to: &mut [MaybeUninit<u8>], pitch: usize) {
    let width = picture.width as usize;
    let rows = picture.pixels.chunks_exact(width).zip(picture.alpha.chunks_exact(width));
    for ((rgb, alpha), out) in rows.zip(to.chunks_exact_mut(pitch)) {
        for ((&[r, g, b], &a), dst) in rgb.iter().zip(alpha).zip(out.as_chunks_mut::<4>().0) {
            *dst = [r, g, b, a].map(MaybeUninit::new);
        }
    }
}

pub(super) fn prepare(
    host: &Host, pool: &Arc<Mutex<Pool>>, output: Output, picture: &Picture, fit: Fit,
) -> Option<Arc<Prepared>> {
    let size = (picture.width, picture.height);
    if picture.width + fit.x > output.size.0 || picture.height + fit.y > output.size.1 {
        return None;
    }
    let pitch = (picture.width as usize * 4).next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT as usize);
    let bytes = pitch * picture.height as usize;
    let spare = {
        let mut pool = pool.lock().unwrap_or_else(|e| e.into_inner());
        if pool.size != size {
            pool.size = size;
            pool.free.clear();
        }
        pool.free.pop()
    };
    let buffer = spare.or_else(|| Buffer::new(host, size, bytes))?;
    // SAFETY: the upload stays mapped. Only a new or fully retired buffer
    // can be here, with pitch bytes for each row.
    write(picture, unsafe { std::slice::from_raw_parts_mut(buffer.mapped as *mut _, bytes) }, pitch);
    let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
        Offset: 0,
        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
            Format: DXGI_FORMAT_R8G8B8A8_UNORM, Width: size.0, Height: size.1, Depth: 1, RowPitch: pitch as u32,
        },
    };
    Some(Arc::new(Prepared {
        buffer: Some(buffer), pool: Arc::downgrade(pool), footprint, upload: Upload::default(), fit,
    }))
}

impl Prepared {
    fn intersects(&self, other: &Self) -> bool {
        let a = self.footprint.Footprint;
        let b = other.footprint.Footprint;
        self.fit.x < other.fit.x + b.Width && other.fit.x < self.fit.x + a.Width
            && self.fit.y < other.fit.y + b.Height && other.fit.y < self.fit.y + a.Height
    }

    fn copy(&self, list: &ID3D12GraphicsCommandList) {
        let buffer = self.buffer.as_ref().unwrap();
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: borrowed pointers, retained by the present.
            pResource: unsafe { std::mem::transmute_copy(&buffer.upload) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: self.footprint },
        };
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(&buffer.texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let read = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
        let write = D3D12_RESOURCE_STATE_COPY_DEST;
        // SAFETY: exclusive first upload, matching RGBA footprint and texture.
        unsafe {
            list.ResourceBarrier(&[transition(&buffer.texture, read, write)]);
            list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            list.ResourceBarrier(&[transition(&buffer.texture, write, read)]);
        }
    }
}

/// Frame generation can reject a list after recording, including on Close
/// failure. Dropping that batch without submitting makes the uploads retry.
#[derive(Default)]
pub(crate) struct Batch {
    panels: Vec<(Arc<Prepared>, bool)>,
    menu: Option<Arc<Job>>,
}

impl Batch {
    pub(crate) fn submitted(mut self) -> Self {
        for (panel, first) in &mut self.panels {
            if std::mem::take(first) {
                panel.upload.finish(true);
            }
        }
        if let Some(menu) = self.menu.take() {
            menu.presented();
        }
        self
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        for (panel, first) in &self.panels {
            if *first {
                panel.upload.finish(false);
            }
        }
    }
}

/// Back is a render target throughout. Keep the submitted batch until
/// the list retires. Unsupported targets or a refused PSO skip the overlay.
pub(crate) fn record(
    host: &Host, list: &ID3D12GraphicsCommandList, back: &ID3D12Resource,
    format: DXGI_FORMAT, width: u32, height: u32,
) -> Option<Batch> {
    if !matches!(format, DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM
        | DXGI_FORMAT_R10G10B10A2_UNORM | DXGI_FORMAT_R16G16B16A16_FLOAT)
    {
        return None;
    }
    let pass = blend::pass(&host.device)?;
    let pipeline = pass.pipeline(&host.device, format)?;
    let white = if format == DXGI_FORMAT_R10G10B10A2_UNORM && crate::hdr::hdr_active() {
        crate::hdr::paper_white()
    } else { 0.0 };
    let mut batch = Batch::default();
    let mut room = Room::default();
    let menu = super::menu_shown();
    // A scale change can leave the previous raster on screen until its
    // replacement is ready. Test against the exact panel we will draw last.
    let mut middle = if menu {
        Place::Middle.panel(host, Output::new(Place::Middle, (width, height)), room)
    } else {
        None
    };
    for place in PLACES {
        if menu && matches!(place, Place::Top | Place::Alert) {
            continue;
        }
        let output = Output::new(place, (width, height));
        let prepared = match place {
            Place::Middle => middle.take(),
            _ => place.panel(host, output, room),
        };
        let Some((panel, job)) = prepared else { continue };
        if place == Place::Corner && middle.as_ref().is_some_and(|(menu, _)| panel.intersects(menu)) {
            continue;
        }
        let Some(first) = panel.upload.begin() else { continue };
        if batch.panels.is_empty() {
            pass.begin(list, host.rtv(0, Some(back), None), &pipeline);
        }
        if first {
            panel.copy(list);
        }
        let f = panel.footprint.Footprint;
        panel.buffer.as_ref().unwrap().view.draw(list, panel.fit, (f.Width, f.Height), format, white);
        match place {
            Place::Corner => room.reserve(output.position, panel.fit, f.Width, f.Height),
            Place::Top => room.top_bottom = panel.fit.y + f.Height,
            Place::Middle => batch.menu = Some(job),
            Place::Alert => {}
        }
        batch.panels.push((panel, first));
    }
    (!batch.panels.is_empty()).then_some(batch)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepared(fit: Fit, width: u32, height: u32) -> Prepared {
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        footprint.Footprint.Width = width;
        footprint.Footprint.Height = height;
        Prepared { buffer: None, pool: Weak::new(), footprint, upload: Upload::default(), fit }
    }

    #[test]
    fn only_overlapping_huds_hide_behind_settings() {
        use crate::overlay::fit;
        use larp_overlay::{PerfView, Size, settings::SIZE};
        let screen = (2560, 1440);
        let raster = |size: Size, fit: Fit| {
            prepared(fit, (size.width * fit.scale).round() as u32, (size.height * fit.scale).round() as u32)
        };
        let settings = |percent| raster(SIZE, fit::settings(screen, percent).unwrap());
        let large = settings(115);
        let small = settings(75);
        let mut view = PerfView { fps: Some(40.0), ..Default::default() };
        let compact = view.size();
        view.full = Some(Default::default());
        view.frames_ms = vec![25.0; 40];
        let full = view.size();
        for position in [PanelPosition::TopLeft, PanelPosition::TopRight,
                         PanelPosition::BottomLeft, PanelPosition::BottomRight] {
            let hud = |size, zoom| raster(size, fit::corner(screen, size, zoom, position).unwrap());
            assert!(hud(full, 100).intersects(&large));
            assert!(!hud(full, 100).intersects(&small));
            assert!(!hud(compact, 75).intersects(&large));
        }
        assert_eq!(PLACES.last(), Some(&Place::Middle));
    }

    #[test]
    fn touching_edges_leave_the_hud_visible_but_one_shared_pixel_hides_it() {
        let panel = |x, y| prepared(Fit { x, y, scale: 1.0, most: 1.0 }, 100, 60);
        let menu = panel(100, 60);
        for (x, y) in [(0, 60), (200, 60), (100, 0), (100, 120)] {
            assert!(!panel(x, y).intersects(&menu));
        }
        for (x, y) in [(1, 1), (199, 1), (1, 119), (199, 119), (100, 60)] {
            assert!(panel(x, y).intersects(&menu));
        }
    }

    #[test]
    fn discarded_lists_retry_and_submitted_textures_are_read_only() {
        let panel = Arc::new(prepared(Fit { x: 0, y: 0, scale: 1.0, most: 1.0 }, 1, 1));
        let record = || Batch {
            panels: vec![(panel.clone(), panel.upload.begin().unwrap())],
            menu: None,
        };
        let discarded = record();
        assert!(discarded.panels[0].1);
        assert_eq!(panel.upload.begin(), None);
        drop(discarded);
        let retry = record();
        assert!(retry.panels[0].1);
        let first = retry.submitted();
        let second = record();
        assert!(!second.panels[0].1);
        drop(second); // A later rejected list cannot undo the first upload.
        let third = record().submitted();
        drop(first);
        assert!(!third.panels[0].1);
        assert_eq!(panel.upload.begin(), Some(false));
    }

    #[test]
    fn upload_preserves_alpha_and_row_padding() {
        let picture = Picture { width: 1, height: 2, pixels: vec![[80, 63, 0], [255; 3]], alpha: vec![102, 255], corner: 0 };
        let mut data = [MaybeUninit::new(0xcc); 32];
        write(&picture, &mut data, 16);
        // SAFETY: padding was initialized too.
        let data = data.map(|b| unsafe { b.assume_init() });
        assert_eq!(&data[..4], &[80, 63, 0, 102]);
        assert_eq!(&data[4..16], &[0xcc; 12]);
        assert_eq!(&data[16..20], &[255; 4]);
    }

    #[test]
    fn settings_change_only_the_affected_outputs() {
        use crate::overlay::*;
        let snapshot = || PLACES.map(|p| Output::new(p, (1920, 1080)));
        let initial = snapshot();
        assert_eq!(initial[0].position, PanelPosition::TopLeft);
        assert_eq!(initial[3].percent, 100);
        assert_eq!(initial[0].opacity, 80);
        ask_panel_scale(500);
        assert_eq!(snapshot()[0].percent, 200);
        assert_eq!(&snapshot()[1..], &initial[1..]);
        ask_panel_scale(100);
        ask_panel_position(PanelPosition::BottomRight);
        assert_ne!(snapshot()[0], initial[0]);
        assert_eq!(&snapshot()[1..], &initial[1..]);
        ask_panel_position(PanelPosition::TopLeft);
        for percent in [0, 75, 115, 500, 100] {
            ask_menu_scale(percent);
            assert_eq!(snapshot()[3].percent, percent.clamp(75, 115));
            assert_eq!(&snapshot()[..3], &initial[..3]);
        }
        for percent in [0, 40, 100, 500, 80] {
            ask_overlay_opacity(percent);
            assert!(snapshot().iter().all(|o| o.opacity == percent.clamp(40, 100)));
        }
        assert_eq!(snapshot(), initial);
    }
}
