//! Opt-in presentation backend. Color stays on the GPU. USER receives exact
//! horizontal spans of nonzero alpha, including holes and antialiasing.
use super::{boundary, frame::SurfaceCrop, platform::Surface};
use ba_desktop_pets_core::{SharedFrame, WorkArea};
use glam::IVec2;
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};
use windows::{
    Win32::{
        Foundation::{HMODULE, HWND, POINT, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::*,
            DirectComposition::*,
            Dxgi::{Common::*, IDXGIDevice, IDXGISurface},
            Gdi::{DeleteObject, ExtCreateRegion, RDH_RECTANGLES, RGNDATAHEADER, SetWindowRgn},
        },
    },
    core::{Error, Interface, Result},
};

struct Hub {
    gpu: ID3D11Device,
    context: ID3D11DeviceContext,
    composition: IDCompositionDevice,
}

impl Hub {
    fn get() -> Result<Rc<Self>> {
        thread_local! { static HUB: RefCell<Weak<Hub>> = RefCell::default(); }
        HUB.with(|slot| unsafe {
            if let Some(hub) = slot.borrow().upgrade()
                && hub.gpu.GetDeviceRemovedReason().is_ok()
            {
                return Ok(hub);
            }
            let mut gpu = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut gpu),
                None,
                None,
            )?;
            let gpu = gpu.ok_or_else(Error::from_thread)?;
            let context = gpu.GetImmediateContext()?;
            // The GL workers may lock or release their WGL objects while the
            // UI thread issues a copy on the same D3D11 immediate context.
            let protection: ID3D11Multithread = context.cast()?;
            let _ = protection.SetMultithreadProtected(true);
            let dxgi: IDXGIDevice = gpu.cast()?;
            let composition = DCompositionCreateDevice(&dxgi)?;
            let hub = Rc::new(Self {
                gpu,
                context,
                composition,
            });
            *slot.borrow_mut() = Rc::downgrade(&hub);
            Ok(hub)
        })
    }
}

pub(super) struct Presenter {
    pub title: String,
    _target: IDCompositionTarget,
    visual: IDCompositionVisual,
    canvas: Option<([i32; 2], IDCompositionSurface)>,
    offset: Option<IVec2>,
    spans: Vec<RECT>,
    previous: Vec<RECT>,
    data: Vec<RECT>,
    geometry: Option<(IVec2, IVec2)>,
    hub: Rc<Hub>,
}

impl Presenter {
    pub fn new(title: &str) -> Result<(Surface, Self)> {
        let hub = Hub::get()?;
        let window = Surface::composition(title)?;
        unsafe {
            let target = hub.composition.CreateTargetForHwnd(window.window, true)?;
            let visual = hub.composition.CreateVisual()?;
            visual.SetBitmapInterpolationMode(
                DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            )?;
            target.SetRoot(&visual)?;
            Ok((
                window,
                Self {
                    title: title.into(),
                    _target: target,
                    visual,
                    hub,
                    canvas: None,
                    offset: None,
                    spans: Vec::new(),
                    previous: Vec::new(),
                    data: Vec::new(),
                    geometry: None,
                },
            ))
        }
    }

    pub fn device(&self) -> ID3D11Device {
        self.hub.gpu.clone()
    }

    pub fn present(
        &mut self,
        window: &mut Surface,
        frame: &SharedFrame,
        mask: Coverage,
        crop: SurfaceCrop,
        top_left: IVec2,
        offset: IVec2,
        limits: &[WorkArea],
    ) -> Result<()> {
        mask.spans(offset, crop.size, top_left, limits, &mut self.spans);
        if self.spans.is_empty() {
            self.geometry = None;
            window.hide();
            return Ok(());
        }
        unsafe {
            let dcomp = &self.hub.composition;
            if self
                .canvas
                .as_ref()
                .is_none_or(|(size, _)| size != &frame.extent)
            {
                let surface = dcomp.CreateSurface(
                    frame.extent[0] as u32,
                    frame.extent[1] as u32,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_ALPHA_MODE_PREMULTIPLIED,
                )?;
                self.visual.SetContent(&surface)?;
                self.canvas = Some((frame.extent, surface));
            }
            if self.offset != Some(offset) {
                self.visual.SetOffsetX2(offset.x as f32)?;
                self.visual.SetOffsetY2(offset.y as f32)?;
                self.offset = Some(offset);
            }
            let (_, canvas) = self.canvas.as_ref().unwrap();
            let mut origin = POINT::default();
            let update: IDXGISurface = canvas.BeginDraw(None, &mut origin)?;
            let copied = update.cast::<ID3D11Texture2D>().map(|dst| {
                self.hub.context.CopySubresourceRegion(
                    &dst,
                    0,
                    origin.x as u32,
                    origin.y as u32,
                    0,
                    frame.texture.as_ref(),
                    0,
                    None,
                );
            });
            drop(update);
            canvas.EndDraw()?;
            copied?;
            self.hub.gpu.GetDeviceRemovedReason()?;
            dcomp.Commit()?;
            if self.spans != self.previous {
                install_region(window.window, &self.spans, &mut self.data)?;
                std::mem::swap(&mut self.previous, &mut self.spans);
            }
            if self.geometry != Some((top_left, crop.size)) || !window.visible() {
                window.show_at(top_left, crop.size)?;
                self.geometry = Some((top_left, crop.size));
            }
            Ok(())
        }
    }
}

// RGNDATA has a fixed-size header followed by sorted, non-overlapping RECTs.
// Use aligned storage. Windows owns the HRGN only after SetWindowRgn succeeds.
fn install_region(hwnd: HWND, spans: &[RECT], data: &mut Vec<RECT>) -> Result<()> {
    let header = RGNDATAHEADER {
        dwSize: size_of::<RGNDATAHEADER>() as u32,
        iType: RDH_RECTANGLES,
        nCount: spans.len() as u32,
        nRgnSize: size_of_val(spans) as u32,
        rcBound: RECT {
            left: spans.iter().map(|r| r.left).min().unwrap(),
            top: spans.first().unwrap().top,
            right: spans.iter().map(|r| r.right).max().unwrap(),
            bottom: spans.last().unwrap().bottom,
        },
    };
    const _: () = assert!(size_of::<RGNDATAHEADER>() == 2 * size_of::<RECT>());
    data.clear();
    data.resize(2, RECT::default());
    data.extend_from_slice(spans);
    unsafe {
        data.as_mut_ptr().cast::<RGNDATAHEADER>().write(header);
        let region = ExtCreateRegion(
            None,
            (header.dwSize + header.nRgnSize) as u32,
            data.as_ptr().cast(),
        );
        if region.is_invalid() {
            return Err(Error::from_thread());
        }
        if SetWindowRgn(hwnd, Some(region), false) == 0 {
            let error = Error::from_thread();
            let _ = DeleteObject(region.into());
            return Err(error);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Coverage<'a> {
    pub pixels: &'a [u8],
    pub width: usize,
}

fn bits(chunk: &[u8]) -> u32 {
    u32::from_le_bytes(chunk[..4].try_into().unwrap())
}

impl Coverage<'_> {
    fn rows(&self) -> std::slice::ChunksExact<'_, u8> {
        self.pixels.chunks_exact(self.width.div_ceil(32) * 8)
    }

    pub fn body_rows(&self) -> impl Iterator<Item = (usize, usize, usize, bool)> {
        self.rows().enumerate().filter_map(|(y, row)| {
            let mut left = usize::MAX;
            let mut right = 0;
            let mut count = 0;
            for (i, pair) in row.chunks_exact(8).enumerate() {
                let mask = bits(&pair[4..]);
                if mask != 0 {
                    left = left.min(i * 32 + mask.trailing_zeros() as usize);
                    right = i * 32 + 32 - mask.leading_zeros() as usize;
                    count += mask.count_ones();
                }
            }
            (count > 0).then_some((y, left, right, count >= 4))
        })
    }

    pub fn supported_columns(&self, bounds: WorkArea) -> (f32, f32) {
        boundary::column_edges(bounds, |x| {
            self.rows()
                .skip(bounds.min.y as usize)
                .take((bounds.max.y - bounds.min.y) as usize)
                .filter(|row| bits(&row[x / 32 * 8 + 4..]) & (1 << (x % 32)) != 0)
                .take(4)
                .count()
        })
    }

    fn spans(
        &self,
        offset: IVec2,
        size: IVec2,
        at: IVec2,
        limits: &[WorkArea],
        out: &mut Vec<RECT>,
    ) {
        out.clear();
        let bounds = WorkArea {
            min: at.as_vec2(),
            max: (at + size).as_vec2(),
        };
        let unclipped = limits.is_empty() || limits.iter().any(|&a| boundary::contains(a, bounds));
        for (y, row) in self.rows().enumerate() {
            let top = offset.y + y as i32;
            if !(0..size.y).contains(&top) {
                continue;
            }
            let mut append = |left: i32, right: i32| {
                let left = left.max(0);
                let right = right.min(size.x);
                if left >= right {
                    return;
                }
                if let Some(prev) = out.last_mut()
                    && prev.top == top
                    && prev.right >= left
                {
                    prev.right = prev.right.max(right);
                } else {
                    out.push(RECT {
                        top,
                        bottom: top + 1,
                        left,
                        right,
                    });
                }
            };
            for (i, pair) in row.chunks_exact(8).enumerate() {
                let mut word = bits(pair);
                let start = offset.x + i as i32 * 32;
                while word != 0 {
                    let first = word.trailing_zeros();
                    let end = first + (word >> first).trailing_ones();
                    word &= u32::MAX.checked_shl(end).unwrap_or(0);
                    let left = start + first as i32;
                    let right = start + end as i32;
                    if unclipped {
                        append(left, right);
                    } else {
                        let y = (top + at.y) as f32;
                        for area in limits {
                            if area.min.y <= y && y < area.max.y {
                                append(
                                    left.max(area.min.x as i32 - at.x),
                                    right.min(area.max.x as i32 - at.x),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec2;

    #[test]
    fn separate_hit_and_body_masks_keep_holes_and_screen_gaps() {
        // Three full words including a hole at 31, then a short final word.
        let mask = [0x7fffffffu32, 0xf, 0xffffffff, 0x3, 7, 0];
        let pixels: Vec<u8> = mask.into_iter().flat_map(u32::to_le_bytes).collect();
        let coverage = Coverage {
            pixels: &pixels,
            width: 67,
        };
        let areas = [
            WorkArea {
                min: Vec2::ZERO,
                max: Vec2::new(49., 20.),
            },
            WorkArea {
                min: Vec2::new(53., 0.),
                max: Vec2::splat(200.),
            },
        ];
        let mut spans = Vec::new();
        coverage.spans(
            IVec2::new(2, 0),
            IVec2::new(68, 4),
            IVec2::new(2, 10),
            &areas,
            &mut spans,
        );
        assert_eq!(
            spans.iter().map(|r| (r.left, r.right)).collect::<Vec<_>>(),
            vec![(2, 33), (34, 47), (51, 68)]
        );
        assert_eq!(
            coverage.body_rows().collect::<Vec<_>>(),
            vec![(0, 0, 34, true)]
        );
    }

    fn capture(at: IVec2, size: IVec2) -> Vec<u8> {
        use windows::Win32::Graphics::{Dwm::DwmFlush, Gdi::*};
        unsafe {
            DwmFlush().unwrap();
            DwmFlush().unwrap();
            let image =
                crate::desktop::platform::Bitmap::new(size.x as u32, size.y as u32).unwrap();
            let desktop = GetDC(None);
            let copied = BitBlt(
                image.context,
                0,
                0,
                size.x,
                size.y,
                Some(desktop),
                at.x,
                at.y,
                SRCCOPY | CAPTUREBLT,
            );
            ReleaseDC(None, desktop);
            copied.unwrap();
            let _ = GdiFlush();
            std::slice::from_raw_parts(image.bits.cast::<u8>(), (size.x * size.y * 4) as usize)
                .to_vec()
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn layered_dirty_frames_keep_exact_colors_and_hit_regions() {
        use windows::Win32::UI::WindowsAndMessaging::{HWND_TOPMOST, WindowFromPoint};
        let _guard = crate::desktop::platform::test_desktop();
        let mut bg = Surface::new("Dirty region test background").unwrap();
        let mut old = Surface::new("Full update").unwrap();
        let mut new = Surface::new("Partial update").unwrap();
        let base = IVec2::new(150, 150);
        bg.paint_at(320, 160, base.as_vec2(), |bytes| bytes.fill(255))
            .unwrap();
        let mut checked = 0;
        for i in 0..32 {
            let size = IVec2::new(if i < 16 { 121 } else { 128 }, 96);
            let crop = SurfaceCrop {
                origin: IVec2::ZERO,
                size,
            };
            let at = base + IVec2::splat(if i < 8 { 5 } else { i });
            let other = at + IVec2::new(146, 0);
            let origin = IVec2::new((i * 7) % 100 - 5, (i * 11) % 75 - 3);
            let image: Vec<u8> = (0..37 * 34)
                .flat_map(|n| {
                    let alpha = [0, 1, 15, 16, 129, 255][((n + i) % 6) as usize];
                    [alpha / 3, alpha / 2, 0, alpha]
                })
                .collect();
            if i == 24 {
                new.hide();
            }
            old.paint_at(size.x as u32, size.y as u32, other.as_vec2(), |bytes| {
                crop.copy_from(&image, 37, origin, bytes)
            })
            .unwrap();
            new.paint_region(
                size.x as u32,
                size.y as u32,
                at.as_vec2(),
                255,
                HWND_TOPMOST,
                |bytes, previous| {
                    Some(crop.update_packed(&image, 37, origin, bytes, previous, at.as_vec2(), &[]))
                },
            )
            .unwrap();
            let screen = capture(at, IVec2::new(146 + size.x, size.y));
            for y in 0..size.y {
                for x in 0..size.x {
                    let j = ((y * (146 + size.x) + x) * 4) as usize;
                    assert_eq!(
                        &screen[j..j + 3],
                        &screen[j + 146 * 4..j + 146 * 4 + 3],
                        "frame {i} at {x},{y}"
                    );
                    let hit = |p: IVec2| unsafe {
                        WindowFromPoint(POINT {
                            x: p.x + x,
                            y: p.y + y,
                        })
                    };
                    assert_eq!(
                        hit(at) == new.window,
                        hit(other) == old.window,
                        "frame {i} at {x},{y}"
                    );
                    checked += 1;
                }
            }
        }
        println!("{checked} layered pixels and hit tests matched");
    }

    #[test]
    #[ignore = "requires a visible desktop, D3D11 and WGL_NV_DX_interop2"]
    fn compare_composed_pixels_and_hits() {
        use ba_desktop_pets_core::{
            DesktopView, GpuRenderer, Mode, Model, Outline, Playback, PoseSampler, Sampling, View,
        };
        use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
        let _guard = crate::desktop::platform::test_desktop();
        let model = Model::load(
            &std::fs::read(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/Reisa.glb"),
            )
            .unwrap(),
        )
        .unwrap();
        let mut gpu = GpuRenderer::new(&model).unwrap();
        let mut sampler = PoseSampler::default();
        let bounds = [WorkArea {
            min: Vec2::ZERO,
            max: Vec2::new(1920., 1040.),
        }];
        let view = DesktopView::new(&bounds, Vec2::new(1050., 900.), 1.04).unwrap();
        let at = IVec2::new(100, 100);
        let mut bg = Surface::new("Test background").unwrap();
        bg.paint_at(640, 640, at.as_vec2(), |pixels| {
            for px in pixels.chunks_exact_mut(4) {
                px.copy_from_slice(&[77, 127, 189, 255]);
            }
        })
        .unwrap();
        let mut reference = Surface::new("Layered reference").unwrap();
        let (mut window, mut presenter) = Presenter::new("Composition test").unwrap();
        let mut expected = Vec::new();
        let mut mask = Vec::new();
        for (mode, sampling, outline) in [
            (Mode::Cafe, Sampling::Clear, Outline::Mesh(0.9)),
            (Mode::Battle, Sampling::Balanced, Outline::Silhouette(1.5)),
            (Mode::Formation, Sampling::Economy, Outline::Off),
        ] {
            let playback = Playback::new(&model, mode, 1);
            for yaw in [0., 0.7, -1.4] {
                let pose = sampler.sample_desktop(
                    &model,
                    playback.presentation_pose(0.),
                    0.08,
                    matches!(outline, Outline::Mesh(_)),
                );
                let v = View {
                    desktop: Some(view),
                    yaw,
                    sampling,
                    outline,
                    ..View::default()
                };
                let region = gpu
                    .render_region(&model, &pose, v, view.surface_size(), &mut expected)
                    .unwrap();
                let (other, image) = gpu
                    .render_shared_region(
                        &model,
                        &pose,
                        v,
                        view.surface_size(),
                        &presenter.device(),
                        &mut mask,
                    )
                    .unwrap();
                assert_eq!((other.width, other.origin), (region.width, region.origin));
                let width = region.width as usize;
                let extent = IVec2::new(width as i32, image.height);
                let size = extent + IVec2::splat(16);
                assert!(size.max_element() < 640);
                let offset = IVec2::splat(8);
                let crop = SurfaceCrop {
                    origin: IVec2::ZERO,
                    size,
                };
                let coverage = Coverage {
                    pixels: &mask,
                    width,
                };
                let areas = [WorkArea {
                    min: at.as_vec2(),
                    max: (at + size - IVec2::splat(30)).as_vec2(),
                }];
                let limits = if yaw < 0. { &areas[..] } else { &[] };
                assert_eq!(expected.len(), width * image.height as usize * 4);
                for (i, px) in expected.chunks_exact(4).enumerate() {
                    let x = i % width;
                    let idx = (i / width * width.div_ceil(32) + x / 32) * 8;
                    assert_eq!(bits(&mask[idx..]) >> (x % 32) & 1, u32::from(px[3] > 0));
                    assert_eq!(
                        bits(&mask[idx + 4..]) >> (x % 32) & 1,
                        u32::from(px[3] >= 16)
                    );
                }
                let mut raw = Vec::new();
                reference
                    .paint_at(size.x as u32, size.y as u32, at.as_vec2(), |bytes| {
                        crop.copy_from(&expected, width as i32, offset, bytes);
                        boundary::crop_to_screens(
                            bytes,
                            WorkArea {
                                min: at.as_vec2(),
                                max: (at + size).as_vec2(),
                            },
                            limits,
                        );
                        raw.extend_from_slice(bytes);
                    })
                    .unwrap();
                let old = capture(at, size);
                reference.hide();
                presenter
                    .present(&mut window, &image, coverage, crop, at, offset, limits)
                    .unwrap();
                let new = capture(at, size);
                let mut wrong_hits = 0;
                let mut max_delta = 0;
                let mut changes = 0;
                for (i, px) in raw.chunks_exact(4).enumerate() {
                    let x = at.x + i as i32 % size.x;
                    let y = at.y + i as i32 / size.x;
                    let hit = unsafe { WindowFromPoint(POINT { x, y }) };
                    if hit != (if px[3] > 0 { window.window } else { bg.window }) {
                        wrong_hits += 1;
                    }
                    for c in 0..3 {
                        let delta = old[4 * i + c].abs_diff(new[4 * i + c]);
                        max_delta = max_delta.max(delta);
                        if delta > 1 {
                            changes += 1;
                        }
                    }
                }
                println!(
                    "{mode:?} {yaw} pixels={} mismatched hits={wrong_hits}, max RGB delta={max_delta}, channels >1={changes}",
                    raw.len() / 4
                );
                assert_eq!(wrong_hits, 0);
                assert!(max_delta <= 1);
                window.hide();
            }
        }
    }

    #[test]
    #[ignore = "requires a GLB directory, D3D11 and WGL_NV_DX_interop2"]
    fn imported_models_match_both_alpha_thresholds() {
        use ba_desktop_pets_core::{
            DesktopView, GpuRenderer, Mode, Model, Outline, Playback, PoseSampler, Sampling, View,
        };
        let dir =
            std::env::var_os("BA_DESKTOP_PETS_IMPORT_CHECK_DIR").expect("specify GLB directory");
        let hub = Hub::get().unwrap();
        let area = [WorkArea {
            min: Vec2::ZERO,
            max: Vec2::new(2560., 1390.),
        }];
        let view = DesktopView::new(&area, Vec2::new(420., 1320.), 1.04).unwrap();
        let mut count = 0;
        let mut checked = 0;
        for item in std::fs::read_dir(dir).unwrap() {
            let path = item.unwrap().path();
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("glb"))
            {
                continue;
            }
            let model = Model::load(&std::fs::read(&path).unwrap()).unwrap();
            let mut gpu = GpuRenderer::new(&model).unwrap();
            let mut sampler = PoseSampler::default();
            let mut pixels = Vec::new();
            let mut mask = Vec::new();
            for (mode, yaw) in [
                (Mode::Cafe, 0.),
                (Mode::Battle, 0.7),
                (Mode::Formation, -1.4),
            ] {
                let playback = Playback::new(&model, mode, 3);
                let pose =
                    sampler.sample_desktop(&model, playback.presentation_pose(0.02), 0.02, true);
                let v = View {
                    desktop: Some(view),
                    yaw,
                    sampling: Sampling::Clear,
                    outline: Outline::Mesh(0.9),
                    ..View::default()
                };
                let region = gpu
                    .render_region(&model, &pose, v, view.surface_size(), &mut pixels)
                    .unwrap();
                let (other, image) = gpu
                    .render_shared_region(
                        &model,
                        &pose,
                        v,
                        view.surface_size(),
                        &hub.gpu,
                        &mut mask,
                    )
                    .unwrap();
                assert_eq!((region.origin, region.width), (other.origin, other.width));
                let width = region.width as usize;
                assert_eq!(pixels.len(), width * image.height as usize * 4);
                let coverage = Coverage {
                    pixels: &mask,
                    width,
                };
                let bounds = WorkArea {
                    min: Vec2::ZERO,
                    max: Vec2::new(width as f32, image.height as f32),
                };
                assert_eq!(
                    coverage.supported_columns(bounds),
                    boundary::supported_columns(&pixels, width, bounds)
                );
                for (i, pixel) in pixels.chunks_exact(4).enumerate() {
                    let x = i % width;
                    let idx = (i / width * width.div_ceil(32) + x / 32) * 8;
                    let hit = bits(&mask[idx..]) >> (x % 32) & 1;
                    let body = bits(&mask[idx + 4..]) >> (x % 32) & 1;
                    assert_eq!(
                        (hit, body),
                        (u32::from(pixel[3] > 0), u32::from(pixel[3] >= 16)),
                        "{path:?} {mode:?} {i}"
                    );
                    checked += 1;
                }
            }
            count += 1;
        }
        assert!(count > 0);
        println!("{count} models, {checked} pixels checked");
    }
}
