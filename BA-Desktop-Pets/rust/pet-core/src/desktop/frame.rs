use ba_desktop_pets_core::{
    GpuRenderer, Model, Outline, PoseSampler, PresentationPose, Projection, Sampling, View,
};
use glam::{IVec2, Vec2};
use std::{
    io,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
    time::Instant,
};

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
    pub pixels: Vec<u8>,
    pub projection: Projection,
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

    pub fn copy_from(self, image: &[u8], side: i32, image_origin: IVec2, target: &mut [u8]) {
        let source = self.origin - image_origin;
        let min = source.max(IVec2::ZERO);
        let max = (source + self.size).min(IVec2::splat(side));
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

    pub fn copy_scaled(self, image: &[u8], side: i32, origin: Vec2, scale: f32, target: &mut [u8]) {
        if scale == 1.0 {
            self.copy_from(image, side, origin.round().as_ivec2(), target);
            return;
        }
        target.fill(0);
        let source_at = self.origin.as_vec2() - origin;
        let min = (-source_at).floor().as_ivec2().max(IVec2::ZERO);
        let max = (Vec2::splat(side as f32 * scale) - source_at)
            .ceil()
            .as_ivec2()
            .min(self.size);
        let pixel = |x, y| ((y * side + x) * 4) as usize;
        for y in min.y..max.y {
            for x in min.x..max.x {
                let center = ((source_at + Vec2::new(x as f32 + 0.5, y as f32 + 0.5)) / scale
                    - Vec2::splat(0.5))
                .clamp(Vec2::ZERO, Vec2::splat(side as f32 - 1.0));
                let a = center.floor().as_ivec2();
                let b = (a + IVec2::ONE).min(IVec2::splat(side - 1));
                let t = center - a.as_vec2();
                let output = ((y * self.size.x + x) * 4) as usize;
                for channel in 0..4 {
                    let upper = image[pixel(a.x, a.y) + channel] as f32 * (1.0 - t.x)
                        + image[pixel(b.x, a.y) + channel] as f32 * t.x;
                    let lower = image[pixel(a.x, b.y) + channel] as f32 * (1.0 - t.x)
                        + image[pixel(b.x, b.y) + channel] as f32 * t.x;
                    target[output + channel] = (upper * (1.0 - t.y) + lower * t.y).round() as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod crop_tests {
    use super::*;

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
    requests: Sender<Request>,
    completed: Receiver<io::Result<Painted>>,
    rendering: bool,
    submitted: Option<Request>,
}

pub struct FramePainter {
    model: Model,
    sampler: PoseSampler,
    gpu: Option<GpuRenderer>,
    sampled_at: Option<Instant>,
}

impl FramePainter {
    fn new(model: Model, hardware: bool) -> Self {
        let gpu = if hardware {
            GpuRenderer::new(&model).ok()
        } else {
            None
        };
        Self {
            model,
            sampler: PoseSampler::default(),
            gpu,
            sampled_at: None,
        }
    }

    fn paint(&mut self, mut request: Request) -> io::Result<Painted> {
        let now = Instant::now();
        let elapsed = self
            .sampled_at
            .replace(now)
            .filter(|_| !request.paused)
            .map_or(0.0, |last| now.duration_since(last).as_secs_f32());
        let hull = self.gpu.is_some() && matches!(request.view.outline, Outline::Mesh(_));
        let pose = self
            .sampler
            .sample(&self.model, request.pose, elapsed, hull);
        let mut pixels = Vec::new();
        let hardware = self.gpu.as_mut().and_then(|renderer| {
            renderer
                .render_pose_fit(&self.model, &pose, request.view, request.side, &mut pixels)
                .ok()
                .map(|(projection, samples, side)| {
                    let name = if renderer.is_hardware() {
                        "OpenGL"
                    } else {
                        "OpenGL 软件驱动"
                    };
                    (projection, samples, side, name)
                })
        });
        let (projection, samples, side, renderer) = match hardware {
            Some(result) => result,
            None => {
                self.gpu = None;
                let (projection, side) = self
                    .model
                    .render_pose_fit(&pose, request.view, request.side, &mut pixels)
                    .map_err(io::Error::other)?;
                (projection, 1, side, "软件光栅化")
            }
        };
        request.side = side;
        Ok(Painted {
            request,
            pixels,
            projection,
            sampling: EffectiveSampling {
                scale: request.view.sampling,
                samples,
                renderer,
            },
        })
    }
}

impl Frames {
    pub fn new(model: Model, serial: bool) -> io::Result<Self> {
        if serial {
            return Ok(Self::Serial(Box::new(FramePainter::new(model, false))));
        }
        let (requests, input) = mpsc::channel::<Request>();
        let (output, completed) = mpsc::channel();
        thread::Builder::new()
            .name("BA Desktop Pets GLB frame".into())
            .spawn(move || {
                let mut painter = FramePainter::new(model, true);
                for request in input {
                    if output.send(painter.paint(request)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self::Worker(Worker {
            requests,
            completed,
            rendering: false,
            submitted: None,
        }))
    }

    pub fn step(&mut self, request: Request) -> io::Result<Option<Painted>> {
        let worker = match self {
            Self::Serial(painter) => return painter.paint(request).map(Some),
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
                .send(request)
                .map_err(|_| io::Error::other("角色绘制线程已停止"))?;
            worker.rendering = true;
            worker.submitted = Some(request);
        }
        Ok(frame)
    }
}
