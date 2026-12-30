use crate::model::{Alpha, Bounds, Model, Pose, Surface, Texture};
use crate::{Transition, WorkArea};
use glam::{Quat, Vec2, Vec3, Vec4};

pub(crate) struct ScreenVertex {
    pub point: Vec2,
    pub depth: f32,
    pub clip_w: f32,
    pub uv: Vec2,
    pub color: Vec4,
}

struct Raster<'a> {
    side: usize,
    color: Vec<[u8; 4]>,
    depth: Vec<f32>,
    part: Vec<usize>,
    textures: &'a [Texture],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sampling {
    Economy,
    Balanced,
    Clear,
}

impl Sampling {
    pub(crate) fn ratio(self) -> (usize, usize) {
        match self {
            Self::Economy => (1, 1),
            Self::Balanced => (3, 2),
            Self::Clear => (2, 1),
        }
    }

    pub fn msaa(self) -> u32 {
        match self {
            Self::Economy => 1,
            Self::Balanced => 2,
            Self::Clear => 4,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Outline {
    #[default]
    Off,
    Silhouette(f32),
    Mesh(f32),
}

pub struct Projection {
    pub eyes: Option<Vec2>,
    pub offset: Vec2,
}

#[derive(Clone, Copy, PartialEq)]
pub struct View {
    pub yaw: f32,
    pub pitch: f32,
    pub sampling: Sampling,
    pub outline: Outline,
    pub desktop: Option<DesktopView>,
}

#[derive(Clone, Copy, PartialEq)]
pub struct DesktopView {
    size: Vec2,
    screen_origin: Vec2,
    foot: Vec2,
    primary_height: f32,
    zoom: f32,
}

impl DesktopView {
    pub fn new(areas: &[WorkArea], foot: Vec2, zoom: f32) -> Option<Self> {
        let primary = areas.first()?;
        let (left, right) = areas
            .iter()
            .fold((primary.min, primary.max), |(min, max), area| {
                (min.min(area.min), max.max(area.max))
            });
        Some(Self {
            size: (right - left).max(Vec2::ONE),
            screen_origin: left,
            foot,
            primary_height: (primary.max.y - primary.min.y).max(1.0),
            zoom,
        })
    }

    pub fn surface_size(self) -> u32 {
        let pixels = (self.primary_height * 0.365 * self.zoom).clamp(64.0, 1024.0);
        (pixels.round() as u32).div_ceil(32) * 32
    }

    pub fn surface_origin(self, side: u32) -> Vec2 {
        (self.foot - Vec2::new(0.5, 0.95) * side as f32).round()
    }

    fn camera(self) -> GroundCamera {
        let eye = Vec3::new(0.0, 29.789228, 140.1473) * (self.size.y / self.primary_height);
        let forward = -eye.normalize();
        GroundCamera {
            eye,
            forward,
            up: Vec3::X.cross(forward),
            focal: self.size.y * 0.5 / (3.957349_f32.to_radians() * 0.5).tan(),
            screen_center: self.screen_origin + self.size * 0.5,
        }
    }

    pub fn body_width(self, ratio: f32) -> f32 {
        let camera = self.camera();
        let center = camera.plane_at(self.foot, 0.0) + Vec3::Y * (1.15 * self.zoom);
        let side = center + Vec3::X * (2.3 * ratio * self.zoom);
        camera
            .screen_at(side)
            .distance(camera.screen_at(center))
            .max(1.0)
    }

    pub(crate) fn body_center(self, anchor: Vec2) -> Vec2 {
        self.screen_at_height(anchor, 1.15)
    }

    pub fn screen_at_height(self, anchor: Vec2, height: f32) -> Vec2 {
        let camera = self.camera();
        camera.screen_at(camera.plane_at(anchor, 0.0) + Vec3::Y * (height * self.zoom))
    }

    pub(crate) fn foot_at_center(self, center: Vec2) -> Vec2 {
        let camera = self.camera();
        let position = camera.plane_at(center, 1.15 * self.zoom);
        camera.screen_at(Vec3::new(position.x, 0.0, position.z))
    }

    pub(crate) fn project_outline(
        self,
        anchor: Vec2,
        reference: Bounds,
        boxes: &[Bounds],
        yaw: f32,
    ) -> WorkArea {
        let view = Self {
            foot: anchor,
            ..self
        };
        let pitch = -5.0_f32.to_radians();
        let orientation = Quat::from_rotation_x(pitch) * Quat::from_rotation_y(yaw);
        let size = view.surface_size();
        let camera = Perspective::new(view, reference, orientation, pitch, size as f32, 1.0);
        let origin = view.surface_origin(size);
        let mut outline = WorkArea {
            min: anchor,
            max: anchor,
        };
        for bounds in boxes {
            for x in [bounds.min.x, bounds.max.x] {
                for y in [bounds.min.y, bounds.max.y] {
                    for z in [bounds.min.z, bounds.max.z] {
                        let point = camera.project(Vec3::new(x, y, z)).0 + origin;
                        outline.min = outline.min.min(point);
                        outline.max = outline.max.max(point);
                    }
                }
            }
        }
        outline
    }

    pub(crate) fn ground_vector(self, at: Vec2, offset: Vec2) -> Vec2 {
        let camera = self.camera();
        let delta = camera.plane_at(at + offset, 0.0) - camera.plane_at(at, 0.0);
        Vec2::new(delta.x, delta.z)
    }

    pub(crate) fn project_floor(
        self,
        anchor: Vec2,
        reference: Bounds,
        points: &[Vec3],
        yaw: f32,
    ) -> Option<f32> {
        let view = Self {
            foot: anchor,
            ..self
        };
        let pitch = -5.0_f32.to_radians();
        let orientation = Quat::from_rotation_x(pitch) * Quat::from_rotation_y(yaw);
        let size = view.surface_size();
        let camera = Perspective::new(view, reference, orientation, pitch, size as f32, 1.0);
        let origin = view.surface_origin(size);
        points
            .iter()
            .map(|&point| camera.project(point).0.y + origin.y)
            .filter(|point| point.is_finite())
            .reduce(f32::max)
    }

    pub(crate) fn screen_vector(self, at: Vec2, offset: Vec2) -> Vec2 {
        let camera = self.camera();
        let ground = camera.plane_at(at, 0.0);
        camera.screen_at(ground + Vec3::new(offset.x, 0.0, offset.y)) - camera.screen_at(ground)
    }
}

struct GroundCamera {
    eye: Vec3,
    forward: Vec3,
    up: Vec3,
    focal: f32,
    screen_center: Vec2,
}

impl GroundCamera {
    fn plane_at(&self, pixel: Vec2, elevation: f32) -> Vec3 {
        let offset = (pixel - self.screen_center) / self.focal;
        let ray = self.forward + Vec3::X * offset.x - self.up * offset.y;
        self.eye + ray * ((elevation - self.eye.y) / ray.y.min(-0.001))
    }

    fn screen_at(&self, world: Vec3) -> Vec2 {
        let offset = world - self.eye;
        let depth = offset.dot(self.forward).max(5.0);
        self.screen_center + Vec2::new(offset.x, -offset.dot(self.up)) * (self.focal / depth)
    }
}

impl Default for View {
    fn default() -> Self {
        Self {
            yaw: 0.0,
            pitch: 5.0_f32.to_radians(),
            sampling: Sampling::Clear,
            outline: Outline::Off,
            desktop: None,
        }
    }
}

impl Model {
    pub fn render(
        &self,
        clip: Option<(usize, f32)>,
        view: View,
        side: u32,
        output: &mut [u8],
    ) -> Result<Projection, &'static str> {
        self.render_blended(clip, None, view, side, output)
    }

    pub fn render_blended(
        &self,
        clip: Option<(usize, f32)>,
        transition: Option<Transition>,
        view: View,
        side: u32,
        output: &mut [u8],
    ) -> Result<Projection, &'static str> {
        if !(16..=1024).contains(&side)
            || output.len() != side as usize * side as usize * 4
            || !view.yaw.is_finite()
            || !view.pitch.is_finite()
        {
            return Err("Invalid render size or view.");
        }
        let pose = self.blended_pose(clip, transition, false);
        let scene = prepare(
            self,
            &pose,
            self.bounds(),
            view,
            side as usize,
            render_resolution(view.sampling, side),
        );
        Ok(draw(self, &pose, scene, view, output, side as usize))
    }

    pub fn render_fit(
        &self,
        clip: Option<(usize, f32)>,
        transition: Option<Transition>,
        view: View,
        minimum: u32,
        output: &mut Vec<u8>,
    ) -> Result<(Projection, u32), &'static str> {
        let pose = self.blended_pose(clip, transition, false);
        self.render_pose_fit(&pose, view, minimum, output)
    }

    pub fn render_pose_fit(
        &self,
        pose: &Pose,
        view: View,
        minimum: u32,
        output: &mut Vec<u8>,
    ) -> Result<(Projection, u32), &'static str> {
        if !(16..=2048).contains(&minimum) || !view.yaw.is_finite() || !view.pitch.is_finite() {
            return Err("Invalid render size or view.");
        }
        let (side, scene) = fit_scene(self, pose, view, minimum);
        output.resize(side as usize * side as usize * 4, 0);
        let projection = draw(self, pose, scene, view, output, side as usize);
        Ok((projection, side))
    }
}

pub(crate) fn render_resolution(sampling: Sampling, side: u32) -> usize {
    let (numerator, denominator) = sampling.ratio();
    (side as usize * numerator).div_ceil(denominator)
}

pub(crate) fn fit_scene(
    model: &Model,
    pose: &Pose,
    view: View,
    minimum: u32,
) -> (u32, SceneProjection) {
    let prepare_at = |side| {
        prepare(
            model,
            pose,
            model.bounds(),
            view,
            side as usize,
            render_resolution(view.sampling, side),
        )
    };
    let initial = prepare_at(minimum);
    let padding = match view.outline {
        Outline::Silhouette(width) => 4.0 + 3.0 * width,
        _ => 4.0,
    };
    let required = (initial.span.max_element() + padding).ceil() as u32;
    let fitted = required.clamp(0, 2048).next_multiple_of(32).max(minimum);
    if fitted > minimum && required > minimum {
        (fitted, prepare_at(fitted))
    } else {
        (minimum, initial)
    }
}

fn draw(
    model: &Model,
    pose: &Pose,
    scene: SceneProjection,
    view: View,
    output: &mut [u8],
    side: usize,
) -> Projection {
    let (numerator, denominator) = view.sampling.ratio();
    let resolution = (side * numerator).div_ceil(denominator);
    let mut raster = Raster {
        side: resolution,
        color: vec![[0; 4]; resolution * resolution],
        depth: vec![f32::NEG_INFINITY; resolution * resolution],
        part: if matches!(view.outline, Outline::Mesh(_)) {
            vec![usize::MAX; resolution * resolution]
        } else {
            Vec::new()
        },
        textures: &model.textures,
    };
    let vertices = scene.vertices;
    let scale = scene.scale;
    let mut translucent = Vec::new();
    for (index, (surface, vertices)) in model.surfaces.iter().zip(&vertices).enumerate() {
        if vertices.is_empty() {
            continue;
        }
        for &triangle in &surface.triangles {
            let corners = triangle.map(|v| &vertices[v as usize]);
            if matches!(surface.alpha, Alpha::Blend) {
                let depth = corners.iter().map(|v| v.depth as f64).sum::<f64>();
                translucent.push((depth, index, triangle));
            } else {
                let part = if pose.outlined[index] {
                    index
                } else {
                    usize::MAX
                };
                raster.triangle(part, surface, corners, scale);
            }
        }
    }
    translucent.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, index, triangle) in translucent {
        raster.triangle(
            usize::MAX,
            &model.surfaces[index],
            triangle.map(|v| &vertices[index][v as usize]),
            scale,
        );
    }
    raster.outline(view.outline, numerator as f32 / denominator as f32);
    downsample(&raster.color, output, side, view.sampling);
    scene.projection
}

pub(crate) struct SceneProjection {
    pub vertices: Vec<Vec<ScreenVertex>>,
    pub hull: Vec<Vec<ScreenVertex>>,
    pub scale: f32,
    pub projection: Projection,
    span: Vec2,
    #[cfg(windows)]
    pub screen_bounds: (Vec2, Vec2),
    #[cfg(windows)]
    pub depth_bounds: (f32, f32),
}

pub(crate) fn prepare(
    model: &Model,
    pose: &Pose,
    bounds: Bounds,
    view: View,
    side: usize,
    resolution: usize,
) -> SceneProjection {
    let size = bounds.max - bounds.min;
    let center = bounds.min + size * 0.5;
    let orientation = Quat::from_rotation_x(view.pitch) * Quat::from_rotation_y(view.yaw);
    let mid = resolution as f32 * 0.5;
    let span = |size: Vec3| size.y.max(size.x.hypot(size.z));
    let fit = if view.desktop.is_none() && pose.bounds.valid() {
        span(size).max(span(pose.bounds.max - pose.bounds.min))
    } else {
        span(size)
    };
    let pixels_per_unit = resolution as f32 * 0.9 / fit;
    let output_scale = side as f32 / resolution as f32;
    let desk = view.desktop.map(|camera| {
        Perspective::new(
            camera,
            model.desktop_bounds(),
            orientation,
            view.pitch,
            resolution as f32,
            output_scale,
        )
    });
    let project = |point: Vec3| -> (Vec2, f32) {
        if let Some(perspective) = &desk {
            perspective.project(point)
        } else {
            let p = orientation * (point - center);
            (
                Vec2::new(mid + p.x * pixels_per_unit, mid - p.y * pixels_per_unit),
                p.z,
            )
        }
    };
    let project_mesh =
        |index: usize, extrude: Option<(f32, &[ScreenVertex])>| -> Vec<ScreenVertex> {
            let surface = &model.surfaces[index];
            if !pose.visible[index] || extrude.is_some() && pose.normals[index].is_empty() {
                return Vec::new();
            }
            surface
                .points
                .iter()
                .zip(&pose.positions[index])
                .enumerate()
                .map(|(vertex_index, (vertex, position))| {
                    let mut position = *position;
                    if let Some((width, body)) = extrude {
                        let distance = if let Some(camera) = &desk {
                            // Reuse the exact depth from the non-extruded vertex.
                            -body[vertex_index].depth * width / (camera.focal * camera.fit)
                        } else {
                            width / (pixels_per_unit * output_scale)
                        };
                        position += pose.normals[index][vertex_index] * distance;
                    }
                    let (point, depth) = project(position);
                    ScreenVertex {
                        point,
                        depth,
                        clip_w: if desk.is_some() { -depth } else { 1.0 },
                        uv: vertex.uv,
                        color: vertex.color,
                    }
                })
                .collect()
        };
    let mut vertices: Vec<Vec<_>> = model
        .surfaces
        .iter()
        .enumerate()
        .map(|(index, _)| project_mesh(index, None))
        .collect();
    let mut hull = if let Outline::Mesh(width) = view.outline
        && pose.normals.iter().any(|part| !part.is_empty())
    {
        (0..model.surfaces.len())
            .map(|index| project_mesh(index, Some((1.522 * width, &vertices[index]))))
            .collect()
    } else {
        Vec::new()
    };
    // Fit the crop to the deformed mesh. The desktop camera stays fixed, and
    // adjusting the crop origin must never move the model by a fractional DIB pixel.
    // Measure projection and depth together. The GL uploader needs the
    // same extrema, so it need not scan both meshes two more times.
    let mut low = Vec2::splat(f32::INFINITY);
    let mut high = Vec2::splat(f32::NEG_INFINITY);
    #[cfg(windows)]
    let mut depth_bounds = (f32::INFINITY, f32::NEG_INFINITY);
    for vertex in vertices.iter().chain(&hull).flatten() {
        if vertex.point.is_finite() {
            low = low.min(vertex.point);
            high = high.max(vertex.point);
        }
        #[cfg(windows)]
        {
            depth_bounds.0 = depth_bounds.0.min(vertex.depth);
            depth_bounds.1 = depth_bounds.1.max(vertex.depth);
        }
    }
    let (image_offset, image_span) = crop_info(low, high, mid);
    let output_offset = (image_offset * output_scale).round();
    let offset = output_offset / output_scale;
    if offset != Vec2::ZERO {
        for vertex in vertices.iter_mut().chain(&mut hull).flatten() {
            vertex.point -= offset;
        }
    }
    let projection = Projection {
        eyes: pose
            .eye
            .filter(|point| point.is_finite())
            .map(|point| (project(point).0 - offset) * output_scale),
        offset: output_offset,
    };

    SceneProjection {
        vertices,
        hull,
        scale: desk.map_or(pixels_per_unit, |view| {
            view.focal * view.fit / (view.floor - view.eye).length() / output_scale
        }),
        projection,
        span: image_span * output_scale,
        #[cfg(windows)]
        screen_bounds: (low - offset, high - offset),
        #[cfg(windows)]
        depth_bounds,
    }
}

struct Perspective {
    eye: Vec3,
    floor: Vec3,
    forward: Vec3,
    up: Vec3,
    origin: Vec3,
    focal: f32,
    fit: f32,
    orientation: Quat,
    pivot_offset: Vec3,
    offset: Vec2,
    pixel_scale: f32,
}

impl Perspective {
    fn new(
        camera: DesktopView,
        bounds: Bounds,
        orientation: Quat,
        pitch: f32,
        resolution: f32,
        output_scale: f32,
    ) -> Self {
        let ground = camera.camera();
        let origin_offset = camera.surface_origin((resolution * output_scale).round() as u32);
        let floor = ground.plane_at(camera.foot, 0.0);
        let origin = Vec3::new(
            0.5 * (bounds.min.x + bounds.max.x),
            bounds.min.y,
            0.5 * (bounds.min.z + bounds.max.z),
        );
        let pivot = Vec3::Y * (2.3 * camera.zoom * 0.5);
        let default_pitch = Quat::from_rotation_x(-5.0_f32.to_radians());
        let pivot_offset = default_pitch * pivot - Quat::from_rotation_x(pitch) * pivot;
        Self {
            eye: ground.eye,
            floor,
            forward: ground.forward,
            up: ground.up,
            origin,
            focal: ground.focal,
            orientation,
            pivot_offset,
            fit: 2.3 * camera.zoom / (bounds.max.y - bounds.min.y).max(0.0001),
            offset: (ground.screen_center - origin_offset) / output_scale,
            pixel_scale: output_scale.recip(),
        }
    }

    fn project(&self, point: Vec3) -> (Vec2, f32) {
        let camera =
            self.floor + self.pivot_offset + self.orientation * (point - self.origin) * self.fit
                - self.eye;
        let depth = camera.dot(self.forward).max(5.0);
        let image = Vec2::new(camera.x, -camera.dot(self.up)) * (self.focal / depth);
        (self.offset + image * self.pixel_scale, -depth)
    }
}

pub(crate) fn downsample(color: &[[u8; 4]], output: &mut [u8], side: usize, sampling: Sampling) {
    let (numerator, denominator) = sampling.ratio();
    let resolution = (side * numerator).div_ceil(denominator);
    if sampling == Sampling::Economy {
        for (pixel, source) in output.chunks_exact_mut(4).zip(color) {
            pixel.copy_from_slice(source);
        }
        return;
    }
    let total = numerator * numerator;
    for (index, output) in output.chunks_exact_mut(4).enumerate() {
        let x = index % side * numerator;
        let y = index / side * numerator;
        let mut pixel = [0_usize; 4];
        for sy in y / denominator..(y + numerator).div_ceil(denominator) {
            let vertical = (y + numerator).min((sy + 1) * denominator) - y.max(sy * denominator);
            for sx in x / denominator..(x + numerator).div_ceil(denominator) {
                let horizontal =
                    (x + numerator).min((sx + 1) * denominator) - x.max(sx * denominator);
                let source = color[sy * resolution + sx];
                for (value, sample) in pixel.iter_mut().zip(source) {
                    *value += sample as usize * horizontal * vertical;
                }
            }
        }
        for (output, sample) in output.iter_mut().zip(pixel) {
            *output = ((sample + total / 2) / total) as u8;
        }
    }
}

fn crop_info(low: Vec2, high: Vec2, midpoint: f32) -> (Vec2, Vec2) {
    if !low.is_finite() {
        return (Vec2::ZERO, Vec2::ZERO);
    }
    // The crop follows large root motion while the desktop projection keeps its scale.
    let crop = |first: f32, last: f32| {
        let min_shift = last + 1.0 - 2.0 * midpoint;
        let max_shift = first - 1.0;
        if min_shift <= max_shift {
            0.0_f32.clamp(min_shift, max_shift)
        } else {
            (first + last) * 0.5 - midpoint
        }
    };
    (
        Vec2::new(crop(low.x, high.x), crop(low.y, high.y)),
        high - low,
    )
}

impl Raster<'_> {
    fn triangle(
        &mut self,
        part: usize,
        surface: &Surface,
        corners: [&ScreenVertex; 3],
        scale: f32,
    ) {
        let [a, b, c] = corners;
        let area = edge(a.point, b.point, c.point);
        if area.abs() < 0.0001 || (area > 0.0 && !surface.double_sided) {
            return;
        }
        let min = a.point.min(b.point).min(c.point).floor().max(Vec2::ZERO);
        let max = a
            .point
            .max(b.point)
            .max(c.point)
            .ceil()
            .min(Vec2::splat(self.side as f32 - 1.0));
        let texture = surface
            .texture
            .map(|(index, s, t)| (&self.textures[index], s, t));
        // A small directional light gives geometry with no texture a readable shape.
        let light = if texture.is_none() {
            let lift = |v: &ScreenVertex| Vec3::new(v.point.x, -v.point.y, v.depth * scale);
            let normal = (lift(b) - lift(a))
                .cross(lift(c) - lift(a))
                .normalize_or_zero();
            0.78 + 0.22 * normal.dot(Vec3::new(-0.24, 0.55, 0.8)).abs()
        } else {
            1.0
        };
        let inverse_area = area.recip();

        for y in min.y as usize..=max.y as usize {
            for x in min.x as usize..=max.x as usize {
                let position = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                let wa = edge(b.point, c.point, position) * inverse_area;
                let wb = edge(c.point, a.point, position) * inverse_area;
                let wc = 1.0 - wa - wb;
                if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                    continue;
                }
                let index = y * self.side + x;
                let depth = a.depth * wa + b.depth * wb + c.depth * wc;
                if depth <= self.depth[index] {
                    continue;
                }
                let mut rgba = surface.color * (a.color * wa + b.color * wb + c.color * wc);
                if let Some((texture, s, t)) = texture {
                    rgba *= texture.sample(a.uv * wa + b.uv * wb + c.uv * wc, s, t);
                }
                let alpha = match surface.alpha {
                    Alpha::Mask(threshold) if rgba.w < threshold => continue,
                    Alpha::Blend => rgba.w.clamp(0.0, 1.0),
                    _ => 1.0,
                };
                let rgb = rgba.truncate().clamp(Vec3::ZERO, Vec3::ONE) * (light * alpha * 255.0);
                let source = [rgb.z, rgb.y, rgb.x, alpha * 255.0];
                if alpha >= 0.6
                    && let Some(slot) = self.part.get_mut(index)
                {
                    *slot = part;
                }
                if matches!(surface.alpha, Alpha::Blend) {
                    for (destination, source) in self.color[index].iter_mut().zip(source) {
                        *destination =
                            (source + f32::from(*destination) * (1.0 - alpha)).round() as u8;
                    }
                } else {
                    self.depth[index] = depth;
                    self.color[index] = source.map(|value| value.round() as u8);
                }
            }
        }
    }

    fn outline(&mut self, mode: Outline, scale: f32) {
        let (width, meshes) = match mode {
            Outline::Off => return,
            Outline::Silhouette(width) => (width, false),
            Outline::Mesh(width) => (width, true),
        };
        let radius = (scale * width.clamp(0.1, 3.0)).ceil() as isize;
        let source = self.color.clone();
        let side = self.side as isize;
        for (index, original) in source.iter().enumerate() {
            let (x, y) = (index as isize % side, index as isize / side);
            let mut neighbor = None;
            let mut edge = false;
            for (dx, dy) in [
                (1, 0),
                (-1, 0),
                (0, 1),
                (0, -1),
                (1, 1),
                (1, -1),
                (-1, 1),
                (-1, -1),
            ] {
                let (nx, ny) = (x + dx * radius, y + dy * radius);
                if !(0..side).contains(&nx) || !(0..side).contains(&ny) {
                    continue;
                }
                let next = (ny * side + nx) as usize;
                let candidate = source[next];
                if candidate[3] > original[3]
                    && neighbor.is_none_or(|color: [u8; 4]| candidate[3] > color[3])
                {
                    neighbor = Some(candidate);
                }
                edge |= meshes
                    && self.part[index] != usize::MAX
                    && self.part[index] != self.part[next]
                    && self.part[next] != usize::MAX
                    && self.depth[index] > self.depth[next];
            }
            if let Some(mut neighbor) = neighbor.filter(|_| original[3] < 48) {
                for channel in &mut neighbor[..3] {
                    *channel = (f32::from(*channel) * 0.76).round() as u8;
                }
                self.color[index] = neighbor;
            } else if edge {
                for channel in &mut self.color[index][..3] {
                    *channel = (f32::from(*channel) * 0.76).round() as u8;
                }
            }
        }
    }
}

fn edge(a: Vec2, b: Vec2, point: Vec2) -> f32 {
    (b - a).perp_dot(point - a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movement_and_following_use_the_same_camera_as_the_model() {
        let screens = [WorkArea {
            min: Vec2::new(-1920.0, 0.0),
            max: Vec2::new(0.0, 1040.0),
        }];
        let foot = Vec2::new(-750.0, 790.0);
        let view = DesktopView::new(&screens, foot, 1.65).unwrap();
        let right = view.screen_vector(foot, Vec2::X);
        let toward_camera = view.screen_vector(foot, Vec2::Y);
        assert!(right.x > toward_camera.y * 3.0);
        assert!(toward_camera.y > 0.0);
        assert!(view.ground_vector(foot, right).distance(Vec2::X) < 0.001);
        let center = view.body_center(foot);
        assert!(center.y < foot.y);
        assert!(view.foot_at_center(center).distance(foot) < 0.01);
    }

    #[test]
    fn subpixel_foot_travel_is_preserved_in_the_layered_window() {
        let areas = [WorkArea {
            min: Vec2::ZERO,
            max: Vec2::new(1920.0, 1040.0),
        }];
        let bounds = Bounds {
            min: Vec3::ZERO,
            max: Vec3::splat(2.3),
        };
        let pitch = -5.0_f32.to_radians();
        let origin = Vec3::new(1.15, 0.0, 1.15);
        let side = 432;
        for step in 0..12 {
            let foot = Vec2::new(804.2, 585.3) + Vec2::new(0.38, 0.17) * step as f32;
            let view = DesktopView::new(&areas, foot, 1.65).unwrap();
            let projection = Perspective::new(
                view,
                bounds,
                Quat::from_rotation_x(pitch),
                pitch,
                side as f32 * 2.0,
                0.5,
            );
            let absolute = projection.project(origin).0 * 0.5 + view.surface_origin(side);
            assert!(absolute.distance(foot) < 0.01, "{absolute:?} vs {foot:?}");
        }
    }
}
