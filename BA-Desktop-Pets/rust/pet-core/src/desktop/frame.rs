use ba_desktop_pets_core::{
    FrameRegion, GpuRenderer, Model, Outline, PoseSampler, PresentationPose, Sampling, View,
};
use glam::{IVec2, Vec2};
use std::{
    io,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
    time::Instant,
};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;

#[derive(Clone, Copy, PartialEq)]
pub struct Request {
    pub view: View,
    pub pose: PresentationPose,
    pub paused: bool,
    pub side: u32,
    pub anchor: Vec2,
    pub manual_placement: bool,
    pub retreat: f32,
}

pub struct Painted {
    pub request: Request,
    /// With a shared texture, two u32 bitmasks per 32 pixels (hit, body).
    /// Otherwise packed BGRA, as used by UpdateLayeredWindow.
    pub pixels: Vec<u8>,
    pub shared: Option<ba_desktop_pets_core::SharedFrame>,
    pub region: FrameRegion,
    pub sampling: EffectiveSampling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceCrop {
    pub origin: IVec2,
    pub size: IVec2,
}

impl SurfaceCrop {
    pub fn fit(previous: Option<Self>, min: IVec2, max: IVec2) -> Self {
        let padding = IVec2::splat(24);
        if let Some(previous) = previous
            && (min - padding).cmpge(previous.origin).all()
            && (max + padding).cmple(previous.origin + previous.size).all()
        {
            return previous;
        }
        // Leave room for the body to turn and jump before showing the window.
        // Later growth keeps the old rectangle instead of sliding it back and
        // forth as the silhouette changes during an animation.
        let reserve = IVec2::splat(((max - min).max_element() / 2).clamp(64, 256));
        let low = min - reserve;
        let high = max + reserve;
        if let Some(previous) = previous {
            let origin = previous.origin.min(low);
            let end = (previous.origin + previous.size).max(high);
            let size = (end - origin + IVec2::splat(31)) / 32 * 32;
            Self { origin, size }
        } else {
            let need = high - low;
            let size = (need + IVec2::splat(31)) / 32 * 32 + IVec2::splat(32);
            Self {
                origin: low - (size - need) / 2,
                size,
            }
        }
    }

    // DIB coordinates, not the actor-relative coordinates used by fit().
    // The previous rectangle includes even alpha=1. The body bounds use a
    // different cutoff and must never determine which pixels get erased.
    pub fn update_packed(
        self,
        image: &[u8],
        width: usize,
        image_origin: IVec2,
        target: &mut [u8],
        previous: Option<Self>,
        top_left: Vec2,
        limits: &[ba_desktop_pets_core::WorkArea],
    ) -> Self {
        let offset = image_origin - self.origin;
        let height = image.len() / 4 / width;
        let start = offset.clamp(IVec2::ZERO, self.size);
        let end = (offset + IVec2::new(width as i32, height as i32)).clamp(start, self.size);
        let next = Self {
            origin: start,
            size: end - start,
        };
        let stride = self.size.x as usize * 4;
        if let Some(old) = previous {
            if next != old {
                let first = old.origin.x as usize * 4;
                let last = first + old.size.x as usize * 4;
                // The new rows overwrite the overlap. Erase only exposed strips.
                let overlap_left = (start.x as usize * 4).clamp(first, last);
                let overlap_right = (end.x as usize * 4).clamp(first, last);
                for y in old.origin.y..old.origin.y + old.size.y {
                    let row = y as usize * stride;
                    if (start.y..end.y).contains(&y) {
                        target[row + first..row + overlap_left].fill(0);
                        target[row + overlap_right..row + last].fill(0);
                    } else {
                        target[row + first..row + last].fill(0);
                    }
                }
            }
        } else {
            target.fill(0);
        }
        if next.size.min_element() == 0 {
            return next;
        }
        let bounds = ba_desktop_pets_core::WorkArea {
            min: top_left + start.as_vec2(),
            max: top_left + end.as_vec2(),
        };
        let clip = !limits.is_empty()
            && !limits
                .iter()
                .any(|&area| super::boundary::contains(area, bounds));
        let bytes = next.size.x as usize * 4;
        for y in start.y..end.y {
            let from = ((y - offset.y) as usize * width + (start.x - offset.x) as usize) * 4;
            let to = y as usize * stride + start.x as usize * 4;
            let row = &mut target[to..to + bytes];
            row.copy_from_slice(&image[from..from + bytes]);
            if clip {
                super::boundary::crop_row(row, bounds.min.x, top_left.y + y as f32, limits);
            }
        }
        next
    }

    pub fn copy_from(self, image: &[u8], side: i32, image_origin: IVec2, target: &mut [u8]) {
        let source = self.origin - image_origin;
        let min = source.max(IVec2::ZERO);
        let height = (image.len() / 4 / side as usize) as i32;
        let max = (source + self.size).min(IVec2::new(side, height));
        let count = max - min;
        if count != self.size {
            target.fill(0);
        }
        if count.x <= 0 || count.y <= 0 {
            return;
        }
        let offset = min - source;
        let bytes = count.x as usize * 4;
        for row in 0..count.y {
            let from = ((min.y + row) * side + min.x) as usize * 4;
            let to = ((offset.y + row) * self.size.x + offset.x) as usize * 4;
            target[to..to + bytes].copy_from_slice(&image[from..from + bytes]);
        }
    }

    pub fn copy_scaled(
        self,
        image: &[u8],
        region: &FrameRegion,
        origin: Vec2,
        scale: f32,
        target: &mut [u8],
    ) {
        if scale == 1.0 {
            self.copy_from(
                image,
                region.width as i32,
                origin.round().as_ivec2() + region.origin,
                target,
            );
            return;
        }
        target.fill(0);
        let side = region.side as i32;
        let width = region.width as i32;
        let height = (image.len() / 4 / width as usize) as i32;
        let source_at = self.origin.as_vec2() - origin;
        let min = (-source_at).floor().as_ivec2().max(IVec2::ZERO);
        let max = (Vec2::splat(side as f32 * scale) - source_at)
            .ceil()
            .as_ivec2()
            .min(self.size);
        // Preserve the original square's interpolation at the packed edges.
        let pixel = |x: i32, y: i32| -> &[u8] {
            let x = x - region.origin.x;
            let y = y - region.origin.y;
            if !(0..width).contains(&x) || !(0..height).contains(&y) {
                return &[0; 4];
            }
            let at = ((y * width + x) * 4) as usize;
            &image[at..at + 4]
        };
        for y in min.y..max.y {
            for x in min.x..max.x {
                let center = ((source_at + Vec2::new(x as f32 + 0.5, y as f32 + 0.5)) / scale
                    - Vec2::splat(0.5))
                .clamp(Vec2::ZERO, Vec2::splat(side as f32 - 1.0));
                let a = center.floor().as_ivec2();
                let b = (a + IVec2::ONE).min(IVec2::splat(side - 1));
                let t = center - a.as_vec2();
                let output = ((y * self.size.x + x) * 4) as usize;
                let (aa, ba, ab, bb) = (
                    pixel(a.x, a.y),
                    pixel(b.x, a.y),
                    pixel(a.x, b.y),
                    pixel(b.x, b.y),
                );
                for channel in 0..4 {
                    let upper = aa[channel] as f32 * (1.0 - t.x) + ba[channel] as f32 * t.x;
                    let lower = ab[channel] as f32 * (1.0 - t.x) + bb[channel] as f32 * t.x;
                    target[output + channel] = (upper * (1.0 - t.y) + lower * t.y).round() as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod crop_tests {
    use super::*;
    use ba_desktop_pets_core::{DesktopView, Mode, Playback, WorkArea};

    #[test]
    fn packed_desktop_frames_match_full_projection_including_alpha() {
        let asset = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets")
            .join(ba_desktop_pets_core::default_model().file);
        let model = Model::load(&std::fs::read(asset).unwrap()).unwrap();
        let mut gpu = GpuRenderer::new(&model).unwrap();
        let areas = [WorkArea {
            min: Vec2::ZERO,
            max: Vec2::new(1920., 1040.),
        }];
        let desktop = DesktopView::new(&areas, Vec2::new(1050., 900.), 1.04).unwrap();
        let mut reference = PoseSampler::default();
        let mut fast = PoseSampler::default();
        let mut full = Vec::new();
        let mut packed = Vec::new();
        for (mode, sampling, outline) in [
            (Mode::Cafe, Sampling::Clear, Outline::Mesh(0.9)),
            (Mode::Battle, Sampling::Balanced, Outline::Silhouette(1.5)),
            (Mode::Formation, Sampling::Economy, Outline::Off),
        ] {
            let playback = Playback::new(&model, mode, 1);
            // Fractional sampling at 165% exposes even a one-unit alpha
            // change if the final viewport is translated to the packed origin.
            let large = DesktopView::new(
                &[WorkArea {
                    min: Vec2::ZERO,
                    max: Vec2::new(2560., 1390.),
                }],
                Vec2::new(420., 1320.),
                1.65,
            )
            .unwrap();
            for (desktop, yaw, pitch, seconds) in [
                (desktop, 0., 5.0_f32, 0.),
                (desktop, 0.7, 5., 0.),
                (desktop, -1.4, 5., 0.),
                (large, -1.4, -5., 0.02),
            ] {
                let request = playback.presentation_pose(seconds);
                let hull = matches!(outline, Outline::Mesh(_));
                let a = reference.sample(&model, request, 0.08, hull);
                let b = fast.sample_desktop(&model, request, 0.08, hull);
                let view = View {
                    desktop: Some(desktop),
                    yaw,
                    pitch: pitch.to_radians(),
                    sampling,
                    outline,
                };
                let (projection, samples, side) = gpu
                    .render_pose_fit(&model, &a, view, desktop.surface_size(), &mut full)
                    .unwrap();
                let region = gpu
                    .render_region(&model, &b, view, desktop.surface_size(), &mut packed)
                    .unwrap();
                assert_eq!(
                    (side, samples, projection.offset),
                    (region.side, region.samples, region.projection.offset)
                );
                let square = FrameRegion {
                    projection,
                    samples,
                    side,
                    origin: IVec2::ZERO,
                    width: side,
                };
                // Compare readbacks separately from copying. Repeated MSAA draws
                // can differ by a least-significant color bit on the same driver.
                let row_bytes = region.width as usize * 4;
                let mut extracted = Vec::with_capacity(packed.len());
                for y in 0..packed.len() / row_bytes {
                    let start = ((region.origin.y as usize + y) * side as usize
                        + region.origin.x as usize)
                        * 4;
                    extracted.extend_from_slice(&full[start..start + row_bytes]);
                }
                let max_delta = extracted
                    .iter()
                    .zip(&packed)
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap();
                let alpha_changes = extracted
                    .iter()
                    .zip(&packed)
                    .skip(3)
                    .step_by(4)
                    .filter(|(a, b)| a != b)
                    .count();
                assert!(
                    max_delta <= 1 && alpha_changes == 0,
                    "{mode:?} {yaw}, max delta {max_delta}, alpha changes {alpha_changes}"
                );
                let crop = SurfaceCrop {
                    origin: IVec2::splat(-13),
                    size: IVec2::splat(side as i32 + 16),
                };
                for scale in [1., 0.76] {
                    let mut expected = vec![0x55; (crop.size.x * crop.size.y * 4) as usize];
                    let mut actual = vec![0xaa; expected.len()];
                    let origin = Vec2::new(2.25, -3.5);
                    crop.copy_scaled(&full, &square, origin, scale, &mut expected);
                    crop.copy_scaled(&extracted, &region, origin, scale, &mut actual);
                    assert!(expected == actual, "{mode:?} {yaw} {scale}");
                }
            }
        }
    }

    #[test]
    fn recycled_patches_match_full_frames_across_gaps_and_screen_edges() {
        let crop = SurfaceCrop {
            origin: IVec2::new(-7, -11),
            size: IVec2::new(47, 35),
        };
        let limits = [
            WorkArea {
                min: Vec2::new(-35., -10.),
                max: Vec2::new(-5., 25.),
            },
            WorkArea {
                min: Vec2::new(1., -6.),
                max: Vec2::new(30., 40.),
            },
        ];
        let mut target = vec![123; 47 * 35 * 4];
        let mut previous = None;
        for i in 0..180 {
            let width = 1 + (i * 13 % 50);
            let height = 1 + (i * 9 % 42);
            let origin = IVec2::new((i * 19 % 78) - 30, (i * 11 % 70) - 15);
            let top_left = Vec2::new((i % 50 - 40) as f32, (i % 11 - 10) as f32);
            let image: Vec<u8> = (0..width * height)
                .flat_map(|j| [0, 0, 0, [0, 1, 15, 16, 255][((j + i) % 5) as usize]])
                .collect();
            let mut expected = vec![0; target.len()];
            crop.copy_from(&image, width, origin, &mut expected);
            super::super::boundary::crop_to_screens(
                &mut expected,
                WorkArea {
                    min: top_left,
                    max: top_left + crop.size.as_vec2(),
                },
                &limits,
            );
            let next = crop.update_packed(
                &image,
                width as usize,
                origin,
                &mut target,
                previous,
                top_left,
                &limits,
            );
            assert!(target == expected, "frame {i}");
            previous = Some(next);
        }
    }

    #[test]
    fn a_walking_silhouette_can_change_without_recentering_or_resizing_the_window() {
        let min = IVec2::new(-112, -470);
        let max = IVec2::new(113, 6);
        let crop = SurfaceCrop::fit(None, min, max);
        for stretch in 0..16 {
            let variation = IVec2::new(stretch, -stretch);
            assert_eq!(
                SurfaceCrop::fit(Some(crop), min + variation, max + variation),
                crop
            );
        }
        let source = [1; 2 * 2 * 4];
        let copy = SurfaceCrop {
            origin: IVec2::splat(-1),
            size: IVec2::splat(3),
        };
        let mut target = [9; 3 * 3 * 4];
        copy.copy_from(&source, 2, IVec2::ZERO, &mut target);
        assert_eq!(&target[..12], &[0; 12]);
        assert_eq!(&target[12..24], &[0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1]);
    }

    #[test]
    fn jumping_and_landing_keep_the_same_window_origin() {
        let idle = (IVec2::new(-71, -402), IVec2::new(151, 19));
        let initial = SurfaceCrop::fit(None, idle.0, idle.1);
        let mut crop = initial;
        for _ in 0..3 {
            for (min, max) in [
                (IVec2::new(-288, -523), IVec2::new(130, 57)),
                (IVec2::new(-90, -500), IVec2::new(295, 55)),
                idle,
            ] {
                crop = SurfaceCrop::fit(Some(crop), min, max);
                assert_eq!(
                    crop, initial,
                    "jumping must not slide the layered-window canvas"
                );
            }
        }
    }

    #[test]
    fn an_expanding_canvas_keeps_every_previous_region() {
        let mut crop = SurfaceCrop::fit(None, IVec2::new(-80, -300), IVec2::new(80, 10));
        for (min, max) in [
            (IVec2::new(-600, -650), IVec2::new(120, 20)),
            (IVec2::new(-60, -300), IVec2::new(650, 10)),
        ] {
            let next = SurfaceCrop::fit(Some(crop), min, max);
            assert!(next.origin.cmple(crop.origin).all());
            assert!(
                (next.origin + next.size)
                    .cmpge(crop.origin + crop.size)
                    .all()
            );
            crop = next;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct EffectiveSampling {
    pub scale: Sampling,
    pub samples: u32,
    pub renderer: &'static str,
}

pub enum Frames {
    Serial(Box<FramePainter>),
    Worker(Worker),
}

pub struct Worker {
    requests: Sender<(Request, Vec<u8>, bool)>,
    sharing: bool,
    spare: Vec<u8>,
    completed: Receiver<io::Result<Painted>>,
    rendering: bool,
    submitted: Option<Request>,
}

pub struct FramePainter {
    model: Model,
    sampler: PoseSampler,
    gpu: Option<GpuRenderer>,
    sampled_at: Option<Instant>,
    device: Option<ID3D11Device>,
}

impl FramePainter {
    fn new(mut model: Model, hardware: bool, device: Option<ID3D11Device>) -> Self {
        let gpu = if hardware {
            GpuRenderer::new(&model).ok()
        } else {
            None
        };
        if gpu.is_some() {
            model.compact_uploaded_textures();
        }
        Self {
            model,
            sampler: PoseSampler::default(),
            gpu,
            sampled_at: None,
            device,
        }
    }

    fn paint(&mut self, mut request: Request, mut pixels: Vec<u8>) -> io::Result<Painted> {
        let now = Instant::now();
        let elapsed = self
            .sampled_at
            .replace(now)
            .filter(|_| !request.paused)
            .map_or(0.0, |last| now.duration_since(last).as_secs_f32());
        let hull = self.gpu.is_some() && matches!(request.view.outline, Outline::Mesh(_));
        let pose = if request.view.desktop.is_some() {
            self.sampler
                .sample_desktop(&self.model, request.pose, elapsed, hull)
        } else {
            self.sampler
                .sample(&self.model, request.pose, elapsed, hull)
        };
        let mut shared = None;
        let hardware = self.gpu.as_mut().and_then(|renderer| {
            if let Some(device) = &self.device {
                match renderer.render_shared_region(
                    &self.model,
                    &pose,
                    request.view,
                    request.side,
                    device,
                    &mut pixels,
                ) {
                    Ok((region, image)) => {
                        shared = Some(image);
                        return Some((region, "OpenGL+DirectComposition"));
                    }
                    Err(err) => {
                        eprintln!("DirectComposition interop: {err}");
                        self.device = None;
                        renderer.stop_sharing();
                    }
                }
            }

            renderer
                .render_region(&self.model, &pose, request.view, request.side, &mut pixels)
                .ok()
                .map(|region| {
                    let name = if renderer.is_hardware() {
                        "OpenGL"
                    } else {
                        "OpenGL 软件驱动"
                    };
                    (region, name)
                })
        });
        let (region, renderer) = match hardware {
            Some(result) => result,
            None => {
                self.gpu = None;
                let (projection, side) = self
                    .model
                    .render_pose_fit(&pose, request.view, request.side, &mut pixels)
                    .map_err(io::Error::other)?;
                (
                    FrameRegion {
                        projection,
                        samples: 1,
                        side,
                        origin: IVec2::ZERO,
                        width: side,
                    },
                    "软件光栅化",
                )
            }
        };
        request.side = region.side;
        let samples = region.samples;
        Ok(Painted {
            request,
            pixels,
            shared,
            region,
            sampling: EffectiveSampling {
                scale: request.view.sampling,
                samples,
                renderer,
            },
        })
    }
}

impl Frames {
    pub fn new(model: Model, serial: bool, device: Option<ID3D11Device>) -> io::Result<Self> {
        if serial {
            return Ok(Self::Serial(Box::new(FramePainter::new(
                model, false, None,
            ))));
        }
        let sharing = device.is_some();
        let (requests, input) = mpsc::channel::<(Request, Vec<u8>, bool)>();
        let (output, completed) = mpsc::channel();
        thread::Builder::new()
            .name("BA Desktop Pets GLB frame".into())
            .spawn(move || {
                let mut painter = FramePainter::new(model, true, device);
                for (request, pixels, shared) in input {
                    if !shared
                        && painter.device.take().is_some()
                        && let Some(gpu) = &mut painter.gpu
                    {
                        gpu.stop_sharing();
                    }
                    if output.send(painter.paint(request, pixels)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self::Worker(Worker {
            requests,
            sharing,
            spare: Vec::new(),
            completed,
            rendering: false,
            submitted: None,
        }))
    }

    pub fn stop_sharing(&mut self) {
        if let Self::Worker(worker) = self
            && worker.sharing
        {
            worker.sharing = false;
            worker.submitted = None;
        }
    }

    pub fn recycle(&mut self, pixels: Vec<u8>) {
        if let Self::Worker(worker) = self {
            worker.spare = pixels;
        }
    }

    pub fn step(&mut self, request: Request) -> io::Result<Option<Painted>> {
        let worker = match self {
            Self::Serial(painter) => return painter.paint(request, Vec::new()).map(Some),
            Self::Worker(worker) => worker,
        };
        let frame = match worker.completed.try_recv() {
            Ok(frame) => Some(frame?),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => return Err(io::Error::other("角色绘制线程已停止")),
        };
        if frame.is_some() {
            worker.rendering = false;
        }
        if !worker.rendering && worker.submitted != Some(request) {
            worker
                .requests
                .send((request, std::mem::take(&mut worker.spare), worker.sharing))
                .map_err(|_| io::Error::other("角色绘制线程已停止"))?;
            worker.rendering = true;
            worker.submitted = Some(request);
        }
        // A shared frame may be in flight when a presentation failed.
        Ok(frame.filter(|f| worker.sharing || f.shared.is_none()))
    }
}
