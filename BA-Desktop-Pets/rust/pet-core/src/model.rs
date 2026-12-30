use crate::animation::{Clip, NodePose};
use crate::{PresentationPose, Transition};
use glam::{Mat4, Quat, Vec2, Vec3, Vec4};
use gltf::{
    accessor::{DataType, Item, Iter},
    buffer,
    image::Format,
    mesh::Mode,
    texture::WrappingMode,
};
use std::collections::HashMap;

mod parts;

pub struct Model {
    pub(crate) surfaces: Vec<Surface>,
    pub(crate) textures: Vec<Texture>,
    nodes: Vec<NodePose>,
    fixed_transforms: Vec<Option<Mat4>>,
    hierarchy: Vec<(usize, Option<usize>)>,
    rest_scale: Vec<f32>,
    skins: Vec<Skin>,
    clips: Vec<Clip>,
    visibility: parts::Visibility,
    collapse_targets: Vec<Vec<usize>>,
    bounds: Bounds,
    desktop_bounds: Bounds,
    body_width_ratio: f32,
    head: Option<usize>,
    eyes: [Option<usize>; 2],
    feet: Option<[usize; 2]>,
}

#[derive(Clone, Copy)]
pub(crate) struct BrakeProfile {
    pub time: f32,
    area: f32,
    progress: [f32; 33],
}

impl BrakeProfile {
    pub fn distance(self, stride_speed: f32) -> f32 {
        stride_speed * self.time * self.area
    }

    pub fn progress(self, elapsed: f32) -> f32 {
        let index = (elapsed / self.time).clamp(0.0, 1.0) * 32.0;
        let first = index.floor() as usize;
        if first == 32 {
            return 1.0;
        }
        self.progress[first] + (self.progress[first + 1] - self.progress[first]) * index.fract()
    }
}

struct Skin {
    joints: Vec<(usize, Mat4)>,
    rest_scale: Vec<f32>,
}

#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    pub min: Vec3,
    pub max: Vec3,
}

pub struct Pose {
    pub(crate) positions: Vec<Vec<Vec3>>,
    pub(crate) normals: Vec<Vec<Vec3>>,
    pub(crate) visible: Vec<bool>,
    pub(crate) outlined: Vec<bool>,
    part_bounds: Vec<Bounds>,
    pub bounds: Bounds,
    pub(crate) eye: Option<Vec3>,
}

#[derive(Clone)]
struct NodeFrame {
    nodes: Vec<NodePose>,
    clip: Option<usize>,
    held: bool,
}

#[derive(Default)]
pub struct PoseSampler {
    displayed: Option<NodeFrame>,
    frozen: Option<NodeFrame>,
    generation: Option<u64>,
    elapsed: f32,
    duration: f32,
}

impl PoseSampler {
    pub fn sample(
        &mut self,
        model: &Model,
        request: PresentationPose,
        elapsed: f32,
        outline: bool,
    ) -> Pose {
        self.sample_frame(model, request, elapsed, outline, true)
    }

    /// The desktop camera uses fixed model bounds. Only visibility is needed
    /// from the deformed triangles, so per-part pose bounds are left empty.
    pub fn sample_desktop(
        &mut self,
        model: &Model,
        request: PresentationPose,
        elapsed: f32,
        outline: bool,
    ) -> Pose {
        self.sample_frame(model, request, elapsed, outline, false)
    }

    fn sample_frame(
        &mut self,
        model: &Model,
        request: PresentationPose,
        elapsed: f32,
        outline: bool,
        measure: bool,
    ) -> Pose {
        let clip = request.sample.map(|sample| (sample.clip, sample.seconds));
        let mut frame = model.node_frame(clip);
        frame.held = request.held;
        if self.generation != Some(request.generation)
            || self
                .displayed
                .as_ref()
                .is_some_and(|last| last.clip != frame.clip)
        {
            self.generation = Some(request.generation);
            self.elapsed = 0.0;
            self.duration = blend_duration(frame.clip.and_then(|index| model.clips.get(index)));
            self.frozen = self.displayed.take().filter(|previous| {
                request.blend
                    && self.duration > 0.0
                    && !compensating_scales(&model.hierarchy, &previous.nodes, &frame.nodes)
            });
        }
        self.elapsed += elapsed.clamp(0.0, 0.1);
        if !request.blend || self.elapsed >= self.duration {
            self.frozen = None;
        }
        if let Some(previous) = &self.frozen {
            model.blend_nodes(previous, &mut frame, self.elapsed / self.duration);
        }
        let pose = model.pose_from_nodes(&frame.nodes, frame.clip, outline, measure);
        self.displayed = Some(frame);
        pose
    }
}

pub(crate) fn blend_seconds(seconds: f32) -> f32 {
    (seconds * 0.35).min(0.18)
}

fn blend_duration(clip: Option<&Clip>) -> f32 {
    clip.map_or(0.18, |clip| blend_seconds(clip.duration))
}

pub(crate) struct Surface {
    pub node: usize,
    pub skin: Option<usize>,
    pub points: Vec<Vertex>,
    pub morphs: Vec<Vec<Vec3>>,
    collapsed_morphs: Vec<usize>,
    used_joints: Vec<usize>,
    influence_groups: Vec<Vec<(usize, f32)>>,
    vertex_groups: Vec<Option<usize>>,
    remote_prop: bool,
    body_mesh: bool,
    pub triangles: Vec<[u32; 3]>,
    pub color: Vec4,
    pub texture: Option<(usize, WrappingMode, WrappingMode)>,
    pub alpha: Alpha,
    pub double_sided: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Alpha {
    Opaque,
    Mask(f32),
    Blend,
}

pub(crate) struct Vertex {
    pub position: Vec3,
    pub normal: Vec3,
    pub uv: Vec2,
    pub color: Vec4,
}

pub(crate) struct Texture {
    pub width: usize,
    pub height: usize,
    pixels: std::sync::OnceLock<Vec<u8>>,
    backup: Vec<u8>,
}

type Result<T> = std::result::Result<T, String>;

impl Model {
    pub fn load(bytes: &[u8]) -> Result<Self> {
        if !bytes.starts_with(b"glTF") {
            return Err("Select a binary glTF 2.0 (.glb) file.".into());
        }
        let gltf =
            gltf::Gltf::from_slice_without_validation(bytes).map_err(|err| err.to_string())?;
        let mut json = gltf.document.into_json();
        // The vector accessor reader below handles the required quantization extension.
        json.extensions_required
            .retain(|extension| extension != "KHR_mesh_quantization");
        let document = gltf::Document::from_json(json).map_err(|err| err.to_string())?;
        let buffers =
            gltf::import_buffers(&document, None, gltf.blob).map_err(|err| err.to_string())?;
        let images =
            gltf::import_images(&document, None, &buffers).map_err(|err| err.to_string())?;
        let scene = document
            .default_scene()
            .or_else(|| document.scenes().next())
            .ok_or("The GLB contains no scene.")?;

        let nodes: Vec<_> = document
            .nodes()
            .map(|node| {
                let (translation, rotation, scale) = node.transform().decomposed();
                let rotation = Quat::from_array(rotation).normalize();
                let morphs = node
                    .weights()
                    .map(<[f32]>::to_vec)
                    .or_else(|| {
                        node.mesh()
                            .and_then(|mesh| mesh.weights().map(<[f32]>::to_vec))
                    })
                    .unwrap_or_else(|| {
                        let targets = node
                            .mesh()
                            .and_then(|mesh| mesh.primitives().next())
                            .map_or(0, |primitive| primitive.morph_targets().len());
                        vec![0.0; targets]
                    });
                NodePose {
                    translation: translation.into(),
                    rotation,
                    scale: scale.into(),
                    morphs,
                    binary_morph_keys: None,
                }
            })
            .collect();
        let mut visited = vec![false; nodes.len()];
        let mut pending: Vec<_> = scene.nodes().map(|node| (node, None)).collect();
        let mut hierarchy = Vec::new();
        while let Some((node, parent)) = pending.pop() {
            let index = node.index();
            if std::mem::replace(&mut visited[index], true)
                || !Mat4::from_cols_array_2d(&node.transform().matrix()).is_finite()
            {
                return Err("Invalid scene node hierarchy or transform.".into());
            }
            pending.extend(node.children().map(|child| (child, Some(index))));
            hierarchy.push((index, parent));
        }

        let textures = images
            .into_iter()
            .map(Texture::decode)
            .collect::<Result<Vec<_>>>()?;
        let clips = document
            .animations()
            .map(|clip| Clip::load(clip, &buffers))
            .collect::<Result<_>>()?;
        let skins: Vec<_> = document
            .skins()
            .map(|skin| read_skin(skin, &buffers))
            .collect();
        let head = document
            .nodes()
            .find(|node| {
                visited[node.index()]
                    && node.name().is_some_and(|name| {
                        name.rsplit([' ', ':', '_', '.'])
                            .next()
                            .is_some_and(|last| last.eq_ignore_ascii_case("head"))
                    })
            })
            .map(|node| node.index());
        let find_bone = |names: &[&str]| {
            document
                .nodes()
                .find(|node| {
                    visited[node.index()]
                        && node.name().is_some_and(|name| {
                            let name = name.to_ascii_lowercase().replace('_', " ");
                            names.iter().any(|suffix| name.ends_with(suffix))
                        })
                })
                .map(|node| node.index())
        };
        let left = find_bone(&["l toe0", "left toebase", "lefttoebase", "l toes"])
            .or_else(|| find_bone(&["l foot", "left foot", "leftfoot"]));
        let right = find_bone(&["r toe0", "right toebase", "righttoebase", "r toes"])
            .or_else(|| find_bone(&["r foot", "right foot", "rightfoot"]));
        let feet = left.zip(right).map(|(left, right)| [left, right]);
        let eyes = [
            find_bone(&["eye l", "left eye", "lefteye"]),
            find_bone(&["eye r", "right eye", "righteye"]),
        ];
        let fixed_transforms = document
            .nodes()
            .map(|node| match node.transform() {
                gltf::scene::Transform::Matrix { matrix } => {
                    Some(Mat4::from_cols_array_2d(&matrix))
                }
                _ => None,
            })
            .collect();
        let mut model = Self {
            surfaces: Vec::new(),
            textures,
            nodes,
            fixed_transforms,
            hierarchy,
            rest_scale: Vec::new(),
            skins,
            clips,
            visibility: parts::Visibility::default(),
            collapse_targets: Vec::new(),
            bounds: Bounds::empty(),
            desktop_bounds: Bounds::empty(),
            body_width_ratio: 0.28,
            head,
            eyes,
            feet,
        };
        let rest = model.world_transforms(&model.nodes);
        model.rest_scale = rest.iter().copied().map(basis_scale).collect();
        for skin in &mut model.skins {
            skin.rest_scale = skin
                .joints
                .iter()
                .map(|&(joint, inverse)| basis_scale(rest[joint] * inverse))
                .collect();
        }
        for node in document.nodes().filter(|node| visited[node.index()]) {
            let Some(mesh) = node.mesh() else { continue };
            let skin = node.skin().map(|skin| skin.index());
            if skin.is_some_and(|i| {
                model.skins[i]
                    .joints
                    .iter()
                    .any(|&(joint, _)| !visited[joint])
            }) {
                return Err("A skin joint is missing from the scene.".into());
            }
            let name = node
                .name()
                .or_else(|| mesh.name())
                .unwrap_or("")
                .to_ascii_lowercase();
            for primitive in mesh.primitives() {
                let Some(surface) = read_surface(primitive, node.index(), skin, &buffers, &name)?
                else {
                    continue;
                };
                if let Some(i) = skin {
                    let joints = model.skins[i].joints.len();
                    if surface.used_joints.iter().any(|&index| index >= joints) {
                        return Err("Invalid vertex joint index.".into());
                    }
                }
                model.surfaces.push(surface);
            }
        }
        model
            .collapse_targets
            .resize_with(model.nodes.len(), Vec::new);
        for surface in &model.surfaces {
            model.collapse_targets[surface.node].extend(&surface.collapsed_morphs);
        }
        for targets in &mut model.collapse_targets {
            targets.sort_unstable();
            targets.dedup();
        }
        model.visibility = parts::prepare(&mut model, &document);
        model.bounds = model.pose(None).bounds;
        if !model.bounds.valid() {
            return Err("The scene has no visible triangular geometry.".into());
        }
        let resting = model
            .clips
            .iter()
            .position(|clip| clip.name.eq_ignore_ascii_case("Cafe_Idle"))
            .map(|index| model.pose(Some((index, 0.0))))
            .unwrap_or_else(|| model.pose(None));
        let body = model.desktop_pose_bounds(&resting);
        model.desktop_bounds = if body.valid() { body } else { model.bounds };

        let torso: Vec<_> = document
            .nodes()
            .map(|node| {
                let name = node.name().unwrap_or("").to_ascii_lowercase();
                ["spine", "pelvis", "hips", "chest", "head"]
                    .iter()
                    .any(|part| name.contains(part))
            })
            .collect();
        model.measure_body(&resting, &torso);
        Ok(model)
    }

    pub fn clips(&self) -> impl Iterator<Item = (&str, f32)> {
        self.clips
            .iter()
            .map(|clip| (clip.name.as_str(), clip.duration))
    }

    pub(crate) fn same_motion(&self, first: usize, second: usize) -> bool {
        self.clips[first].same_motion(&self.clips[second])
    }

    pub fn bounds(&self) -> Bounds {
        self.bounds
    }

    pub(crate) fn desktop_bounds(&self) -> Bounds {
        self.desktop_bounds
    }

    fn desktop_pose_bounds(&self, pose: &Pose) -> Bounds {
        let mut body = Bounds::empty();
        for (surface, bounds) in self.surfaces.iter().zip(&pose.part_bounds) {
            if !surface.remote_prop {
                body.include(*bounds);
            }
        }
        let core = body;
        for (surface, bounds) in self.surfaces.iter().zip(&pose.part_bounds) {
            if bounds.valid()
                && surface.remote_prop
                && (!core.valid()
                    || core.distance(*bounds) <= (2.0 * (core.max - core.min).length()).max(3.0))
            {
                body.include(*bounds);
            }
        }
        body
    }

    pub(crate) fn idle_placement_boxes(&self, clip: usize) -> Vec<Bounds> {
        let mut boxes = vec![Bounds::empty(); self.surfaces.len()];
        let duration = self.clips[clip].duration;
        for fraction in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let pose = self.pose(Some((clip, duration * fraction)));
            for (bounds, part) in boxes.iter_mut().zip(pose.part_bounds) {
                if part.valid() {
                    bounds.include(part);
                }
            }
        }
        boxes.retain(|bounds| bounds.valid());
        boxes
    }

    pub(crate) fn idle_floor_points(&self, clip: usize) -> Vec<Vec3> {
        let pose = self.pose(Some((clip, 0.0)));
        let mut body = Bounds::empty();
        for (surface, bounds) in self.surfaces.iter().zip(&pose.part_bounds) {
            if surface.body_mesh && bounds.valid() {
                body.include(*bounds);
            }
        }
        if !body.valid() {
            return Vec::new();
        }
        // Keep the lower body of a fixed resting pose. Animation props and
        // fictitious AABB corners must not reserve space below the feet.
        let ceiling = body.min.y + (body.max.y - body.min.y) * 0.25;
        let normalized = 2.3 / (self.bounds.max.y - self.bounds.min.y).max(0.0001);
        let minimum_area_squared = 1.0e-16 / normalized.powi(4);
        let mut points = Vec::new();
        for (index, surface) in self.surfaces.iter().enumerate() {
            if !surface.body_mesh || !pose.visible[index] {
                continue;
            }
            let positions = &pose.positions[index];
            for triangle in &surface.triangles {
                let vertices = triangle.map(|i| positions[i as usize]);
                if (vertices[1] - vertices[0])
                    .cross(vertices[2] - vertices[0])
                    .length_squared()
                    <= minimum_area_squared
                {
                    continue;
                }
                for position in vertices {
                    if !position.is_finite() || position.y > ceiling {
                        continue;
                    }
                    points.push(position);
                }
            }
        }
        points.sort_unstable_by(|a, b| {
            a.x.total_cmp(&b.x)
                .then(a.y.total_cmp(&b.y))
                .then(a.z.total_cmp(&b.z))
        });
        points.dedup();
        points
    }

    /// The GPU already owns a full copy. Keep a lossless in-memory backup
    /// so software fallback still works if the original GLB was moved.
    pub fn compact_uploaded_textures(&mut self) {
        for texture in &mut self.textures {
            if let Some(pixels) = texture.pixels.get()
                && pixels.len() >= 65536
                && texture.backup.is_empty()
            {
                let backup = miniz_oxide::deflate::compress_to_vec(pixels, 1);
                if backup.len() < pixels.len() / 2 {
                    texture.backup = backup;
                    texture.pixels.take();
                }
            }
        }
    }

    pub fn body_width_ratio(&self) -> f32 {
        self.body_width_ratio
    }

    pub fn gaze_height(&self) -> Option<f32> {
        let eye = self.eye_origin(&self.world_transforms(&self.nodes))?;
        let bounds = self.desktop_bounds;
        let height = (eye.y - bounds.min.y) * 2.3 / (bounds.max.y - bounds.min.y);
        height.is_finite().then_some(height)
    }

    fn measure_body(&mut self, pose: &Pose, torso: &[bool]) {
        let ground = self.desktop_bounds.min.y;
        let height = self.desktop_bounds.max.y - ground;
        let mut vertices = Vec::new();
        for (part, positions) in self.surfaces.iter().zip(&pose.positions) {
            let Some(skin) = part.skin.filter(|_| part.body_mesh) else {
                continue;
            };
            for (group, position) in part.vertex_groups.iter().zip(positions) {
                let relative_y = (position.y - ground) / height;
                if !(0.35..=0.90).contains(&relative_y) {
                    continue;
                }
                let weight: f32 = group
                    .iter()
                    .flat_map(|&group| &part.influence_groups[group])
                    .filter(|&&(joint, _)| torso[self.skins[skin].joints[joint].0])
                    .map(|&(_, weight)| weight)
                    .sum();
                if weight >= 0.5 {
                    vertices.push(position.x);
                }
            }
        }
        if vertices.len() >= 20 {
            vertices.sort_unstable_by(f32::total_cmp);
            let tail = (vertices.len() - 1) * 2 / 100;
            let measured = (vertices[vertices.len() - 1 - tail] - vertices[tail]) / height;
            if measured.is_finite() && measured >= 0.1 / 2.3 {
                self.body_width_ratio = measured;
            }
        }
    }

    pub fn pose(&self, clip: Option<(usize, f32)>) -> Pose {
        self.blended_pose(clip, None, false)
    }

    pub(crate) fn blended_pose(
        &self,
        clip: Option<(usize, f32)>,
        transition: Option<Transition>,
        hull: bool,
    ) -> Pose {
        let mut frame = self.node_frame(clip);
        if let Some(transition) = transition {
            let previous = self.node_frame(Some((transition.from.clip, transition.from.seconds)));
            if !compensating_scales(&self.hierarchy, &previous.nodes, &frame.nodes) {
                self.blend_nodes(&previous, &mut frame, transition.progress);
            }
        }
        self.build_pose(&frame.nodes, frame.clip, hull)
    }

    fn node_frame(&self, clip: Option<(usize, f32)>) -> NodeFrame {
        NodeFrame {
            nodes: self.sample_nodes(clip),
            clip: clip.map(|(index, _)| index),
            held: false,
        }
    }

    fn blend_nodes(&self, source: &NodeFrame, target: &mut NodeFrame, progress: f32) {
        let t = progress.clamp(0.0, 1.0);
        if t == 1.0 {
            return;
        }
        let t = t * t * (3.0 - 2.0 * t);
        let released = source.held && !target.held;
        let switching_clip = source.clip != target.clip;
        for (index, ((from, to), rest)) in source
            .nodes
            .iter()
            .zip(&mut target.nodes)
            .zip(&self.nodes)
            .enumerate()
        {
            let rest = rest.scale.abs();
            let hidden =
                |scale: Vec3| rest.max_element() > 1.0e-12 && scale.cmple(rest * 0.0011).all();
            // Scale-authored visibility switches use the destination transform
            // immediately. Children with ordinary pose changes still blend.
            if hidden(from.scale.abs()) != hidden(to.scale.abs()) {
                continue;
            }
            to.rotation = from.rotation.slerp(to.rotation, t);
            to.translation = from.translation.lerp(to.translation, t);
            to.scale = from.scale.lerp(to.scale, t);
            let binary_keys =
                |keys: Option<&[bool]>, morph| keys.map(|keys| keys.get(morph) == Some(&true));
            for (morph, weight) in to.morphs.iter_mut().enumerate() {
                let previous = from.morphs.get(morph).copied().unwrap_or_default();
                // A binary STEP track that collapses this geometry switches
                // between meshes. Intermediate weights would grow a face or prop.
                if (released || switching_clip)
                    && matches!((previous, *weight), (0.0, 1.0) | (1.0, 0.0))
                    && self.collapse_targets[index].contains(&morph)
                    && matches!(
                        (
                            binary_keys(from.binary_morph_keys.as_deref(), morph),
                            binary_keys(to.binary_morph_keys.as_deref(), morph),
                        ),
                        (Some(true), Some(true) | None) | (None, Some(true))
                    )
                {
                    if !released && t < 0.5 {
                        *weight = previous;
                    }
                    continue;
                }
                *weight = previous * (1.0 - t) + *weight * t;
            }
        }
    }

    fn sample_nodes(&self, clip: Option<(usize, f32)>) -> Vec<NodePose> {
        let mut nodes = self.nodes.clone();
        if let Some((clip, time)) =
            clip.and_then(|(i, time)| self.clips.get(i).map(|clip| (clip, time)))
        {
            clip.sample(&mut nodes, time.max(0.0), &self.hierarchy);
        }
        nodes
    }

    pub(crate) fn brake_profile(&self, clip: usize) -> Option<BrakeProfile> {
        let feet = self.feet?;
        let duration = self.clips.get(clip)?.duration;
        if let Some(profile) = self.foot_plant(clip, duration, feet) {
            return Some(profile);
        }
        let limit = duration.min(0.65);
        if limit < 0.07 {
            return None;
        }
        const SAMPLES: usize = 21;
        let time_step = limit / (SAMPLES - 1) as f32;
        let trajectory: Vec<_> = (0..SAMPLES)
            .map(|index| {
                let nodes = self.sample_nodes(Some((clip, index as f32 * time_step)));
                let world = self.world_transforms(&nodes);
                feet.map(|node| world[node].transform_point3(Vec3::ZERO))
            })
            .collect();
        if trajectory.iter().flatten().any(|point| !point.is_finite()) {
            return None;
        }
        let height = self.bounds.max.y - self.bounds.min.y;
        let frame_motion: Vec<_> = trajectory
            .windows(2)
            .map(|pair| {
                let lower = usize::from(pair[1][1].y < pair[1][0].y);
                let delta = pair[1][lower] - pair[0][lower];
                delta.x.hypot(delta.z)
            })
            .collect();
        let peak = frame_motion.iter().copied().fold(0.0, f32::max);
        if peak < height * 0.0001 {
            return None;
        }
        let settle = frame_motion
            .windows(3)
            .rposition(|steps| {
                steps[0] > peak * 0.15 && steps[1..].iter().all(|step| *step <= peak * 0.15)
            })
            .map_or(SAMPLES - 1, |index| index + 2);
        let time = (settle as f32 * time_step).clamp(0.16, 0.6).min(limit);
        let support = frame_motion.iter().take(settle).sum::<f32>() / height.max(f32::EPSILON);
        let shape = (3.4 - support * 4.0).clamp(1.6, 3.4);
        Some(BrakeProfile {
            time,
            area: shape.recip(),
            progress: std::array::from_fn(|index| 1.0 - (1.0 - index as f32 / 32.0).powf(shape)),
        })
    }

    fn foot_plant(&self, clip: usize, duration: f32, feet: [usize; 2]) -> Option<BrakeProfile> {
        let steps = (duration * 60.0).ceil().clamp(0.0, 3600.0) as usize;
        if steps < 8 {
            return None;
        }
        let step = duration / steps as f32;
        let fit = 2.3 / (self.desktop_bounds.max.y - self.desktop_bounds.min.y);
        let frames: Vec<_> = (0..=steps)
            .map(|index| {
                let nodes = self.sample_nodes(Some((clip, index as f32 * step)));
                let world = self.world_transforms(&nodes);
                feet.map(|node| world[node].transform_point3(Vec3::ZERO) * fit)
            })
            .collect();
        let floor = frames
            .iter()
            .flatten()
            .map(|foot| foot.y)
            .fold(f32::INFINITY, f32::min);
        let stable_for = (0.15 / step).ceil().max(2.0) as usize;
        let planted = (1..steps.saturating_sub(stable_for)).find(|&index| {
            (0..2).any(|foot| {
                let at = frames[index][foot];
                let settled = frames[steps][foot];
                if at.y > floor + 0.045 || (at.x - settled.x).hypot(at.z - settled.z) > 0.055 {
                    return false;
                }
                let mut travel = 0.0;
                for pair in frames[index..=index + stable_for].windows(2) {
                    let movement = pair[1][foot] - pair[0][foot];
                    travel += movement.x.hypot(movement.z);
                    if travel > 0.018 || pair[1][foot].y > floor + 0.045 {
                        return false;
                    }
                }
                true
            })
        })?;
        let time = planted as f32 * step;
        if time < 0.12 {
            return None;
        }
        let support: f32 = frames[..=planted]
            .windows(2)
            .map(|pair| {
                let foot = usize::from(pair[0][0].y + pair[1][0].y > pair[0][1].y + pair[1][1].y);
                let (a, b) = (pair[0][foot], pair[1][foot]);
                if (a.y + b.y) * 0.5 <= floor + 0.070 {
                    (a.z - b.z).max(0.0)
                } else {
                    0.0
                }
            })
            .sum();
        let requested_area = ((support / 2.376).max(0.060) / time).min(0.5);
        let integrate = |power: f32| {
            let mut sum = [0.0; 33];
            let mut last = 1.0;
            for index in 1..=32 {
                let t = index as f32 / 32.0;
                let speed = (1.0 - t * t * (3.0 - 2.0 * t)).max(0.0).powf(power);
                sum[index] = sum[index - 1] + (last + speed) / 64.0;
                last = speed;
            }
            sum
        };
        let (mut lower, mut upper) = (1.0, 64.0);
        for _ in 0..18 {
            let middle = (lower + upper) * 0.5;
            if integrate(middle)[32] > requested_area {
                lower = middle;
            } else {
                upper = middle;
            }
        }
        let mut progress = integrate((lower + upper) * 0.5);
        let area = progress[32];
        for distance in &mut progress {
            *distance /= area;
        }
        Some(BrakeProfile {
            time,
            area,
            progress,
        })
    }

    fn world_transforms(&self, nodes: &[NodePose]) -> Vec<Mat4> {
        let mut world = vec![Mat4::IDENTITY; nodes.len()];
        for &(index, parent) in &self.hierarchy {
            let node = &nodes[index];
            let local = self.fixed_transforms[index].unwrap_or_else(|| {
                Mat4::from_scale_rotation_translation(node.scale, node.rotation, node.translation)
            });
            world[index] = parent.map_or(local, |parent| world[parent] * local);
        }
        world
    }

    fn eye_origin(&self, world: &[Mat4]) -> Option<Vec3> {
        let point = |eye: usize| world[eye].transform_point3(Vec3::ZERO);
        match self.eyes {
            [Some(left), Some(right)] => Some((point(left) + point(right)) * 0.5),
            [Some(eye), None] | [None, Some(eye)] => Some(point(eye)),
            _ => self.head.map(point),
        }
    }

    fn build_pose(&self, nodes: &[NodePose], clip: Option<usize>, hull: bool) -> Pose {
        self.pose_from_nodes(nodes, clip, hull, true)
    }

    fn pose_from_nodes(
        &self,
        nodes: &[NodePose],
        clip: Option<usize>,
        hull: bool,
        measure: bool,
    ) -> Pose {
        let world = self.world_transforms(nodes);
        let palettes: Vec<Vec<_>> = self
            .skins
            .iter()
            .map(|skin| {
                skin.joints
                    .iter()
                    .zip(&skin.rest_scale)
                    .map(|(&(joint, inverse), &rest)| {
                        let matrix = world[joint] * inverse;
                        (matrix, collapsed(matrix, rest))
                    })
                    .collect()
            })
            .collect();
        let mut pose = Pose {
            positions: Vec::new(),
            normals: Vec::new(),
            visible: Vec::new(),
            outlined: Vec::new(),
            part_bounds: Vec::with_capacity(self.surfaces.len()),
            bounds: Bounds::empty(),
            eye: self.eye_origin(&world),
        };
        let normalized = 2.3 / (self.bounds.max.y - self.bounds.min.y).max(0.0001);
        let minimum_area_squared = if self.bounds.valid() {
            1.0e-16 / normalized.powi(4)
        } else {
            f32::MIN_POSITIVE
        };
        for surface in &self.surfaces {
            let palette = surface.skin.map(|skin| &palettes[skin]);
            let matrix = world[surface.node];
            let hidden = if let Some(palette) = palette.filter(|_| !surface.used_joints.is_empty())
            {
                surface.used_joints.iter().all(|&joint| palette[joint].1)
            } else {
                collapsed(matrix, self.rest_scale[surface.node])
            };
            let morphs = &nodes[surface.node].morphs;
            let collapsed_morph = surface.collapsed_morphs.iter().any(|&target| {
                morphs.get(target) == Some(&1.0)
                    && morphs
                        .iter()
                        .take(surface.morphs.len())
                        .enumerate()
                        .all(|(index, &weight)| index == target || weight == 0.0)
            });
            // Skinning a mesh collapsed to a point with different joints can
            // pull it open again during a transition. Skip it before skinning.
            if hidden || collapsed_morph || !self.visibility.includes(surface.node, clip) {
                pose.positions.push(Vec::new());
                pose.normals.push(Vec::new());
                pose.visible.push(false);
                pose.outlined.push(false);
                pose.part_bounds.push(Bounds::empty());
                continue;
            }
            let outlined = !matches!(surface.alpha, Alpha::Blend);
            let outline = hull && outlined;
            let transforms: Vec<_> =
                surface
                    .skin
                    .zip(palette)
                    .map_or_else(Vec::new, |(skin, palette)| {
                        surface
                            .influence_groups
                            .iter()
                            .map(|group| {
                                let mut matrix = Mat4::ZERO;
                                let mut rest = 0.0;
                                for &(joint, weight) in group {
                                    matrix += palette[joint].0 * weight;
                                    if outline {
                                        rest += self.skins[skin].rest_scale[joint] * weight;
                                    }
                                }
                                (
                                    matrix,
                                    if outline {
                                        outline_strength(matrix, rest)
                                    } else {
                                        1.0
                                    },
                                )
                            })
                            .collect()
                    });
            let rigid_strength = if outline {
                outline_strength(matrix, self.rest_scale[surface.node])
            } else {
                1.0
            };
            let mut normals = if outline {
                Vec::with_capacity(surface.points.len())
            } else {
                Vec::new()
            };
            let active_morphs: Vec<_> = surface
                .morphs
                .iter()
                .zip(morphs)
                .filter(|&(_, &weight)| weight != 0.0)
                .collect();
            let positions: Vec<_> = surface
                .points
                .iter()
                .enumerate()
                .map(|(index, vertex)| {
                    let mut p = vertex.position;
                    for &(deltas, weight) in &active_morphs {
                        p += deltas[index] * *weight;
                    }
                    let (transform, strength) = surface
                        .vertex_groups
                        .get(index)
                        .copied()
                        .flatten()
                        .map_or((matrix, rigid_strength), |group| transforms[group]);
                    if outline {
                        normals.push(
                            transform
                                .transform_vector3(vertex.normal)
                                .normalize_or_zero()
                                * strength,
                        );
                    }
                    transform.transform_point3(p)
                })
                .collect();
            let mut bounds = Bounds::empty();
            let mut area = false;
            for triangle in &surface.triangles {
                let [a, b, c] = triangle.map(|index| positions[index as usize]);
                if !a.is_finite()
                    || !b.is_finite()
                    || !c.is_finite()
                    || (b - a).cross(c - a).length_squared() <= minimum_area_squared
                {
                    continue;
                }
                area = true;
                if !measure {
                    break;
                }
                for point in [a, b, c] {
                    bounds.min = bounds.min.min(point);
                    bounds.max = bounds.max.max(point);
                }
            }
            if !area {
                normals.clear();
            }
            pose.positions.push(positions);
            pose.normals.push(normals);
            pose.visible.push(area);
            pose.outlined.push(area && outlined);
            pose.bounds.include(bounds);
            pose.part_bounds.push(bounds);
        }
        pose
    }
}

impl Bounds {
    fn empty() -> Self {
        Self {
            min: Vec3::splat(f32::INFINITY),
            max: Vec3::splat(f32::NEG_INFINITY),
        }
    }

    pub fn valid(self) -> bool {
        let size = self.max - self.min;
        size.is_finite() && size.max_element() > f32::EPSILON
    }

    fn include(&mut self, bounds: Self) {
        self.min = self.min.min(bounds.min);
        self.max = self.max.max(bounds.max);
    }

    fn distance(self, other: Self) -> f32 {
        (self.min - other.max)
            .max(other.min - self.max)
            .max(Vec3::ZERO)
            .length()
    }
}

fn basis_scale(matrix: Mat4) -> f32 {
    matrix
        .x_axis
        .truncate()
        .length_squared()
        .max(matrix.y_axis.truncate().length_squared())
        .max(matrix.z_axis.truncate().length_squared())
        .sqrt()
}

fn collapsed(matrix: Mat4, rest: f32) -> bool {
    rest > 1.0e-12 && basis_scale(matrix) <= rest * 0.0011
}

fn outline_strength(matrix: Mat4, rest: f32) -> f32 {
    // Outlining with unit normals would give a shrunken accessory a full-size
    // edge even while the visible mesh is about to disappear.
    if rest > 1.0e-12 {
        (basis_scale(matrix) / (0.1 * rest)).clamp(0.0, 1.0)
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battle_stopping_and_running_draw_one_complete_mouth_during_the_blend() {
        let bytes = include_bytes!("../../../assets/Reisa.glb");
        let model = Model::load(bytes).unwrap();
        let document = gltf::Gltf::from_slice_without_validation(bytes)
            .unwrap()
            .document;
        let mouths: Vec<_> = model
            .surfaces
            .iter()
            .enumerate()
            .filter_map(|(i, surface)| {
                let node = document.nodes().nth(surface.node).unwrap();
                matches!(node.name(), Some("Mouth_704" | "Mouth_704_Flipped")).then_some(i)
            })
            .collect();
        let find = |name| model.clips().position(|(clip, _)| clip == name).unwrap();
        let request = |clip, seconds, generation| PresentationPose {
            sample: Some(crate::Sample { clip, seconds }),
            generation,
            blend: true,
            held: false,
        };
        for (from, to) in [
            ("Move_Ing", "Move_End_Normal"),
            ("Move_End_Normal", "Move_Ing"),
            ("Move_End_Normal", "Normal_Idle"),
        ] {
            let (source, target) = (find(from), find(to));
            let dt = 1.0 / 72.0;
            let mut sampler = PoseSampler::default();
            let outgoing = sampler.sample(&model, request(source, 0.2, 1), 0.0, true);
            let incoming = model.pose(Some((target, 0.0)));
            let visible = |pose: &Pose| {
                mouths
                    .iter()
                    .copied()
                    .filter(|&i| pose.visible[i])
                    .collect::<Vec<_>>()
            };
            let old = visible(&outgoing);
            let new = visible(&incoming);
            assert_eq!(old.len(), 1);
            assert_eq!(new.len(), 1);
            assert_ne!(old, new);
            for frame in 1..=14 {
                let pose = sampler.sample(&model, request(target, frame as f32 * dt, 2), dt, true);
                assert_eq!(visible(&pose).len(), 1, "{from} -> {to}, frame {frame}");
                let bits = &sampler.displayed.as_ref().unwrap().nodes;
                assert!(mouths.iter().all(|&part| {
                    matches!(bits[model.surfaces[part].node].morphs[0], 0.0 | 1.0)
                }));
            }
        }
    }

    #[test]
    fn first_switch_frame_counts_time_since_the_previous_frame() {
        let model = Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap();
        let clip = |name| model.clips().position(|(entry, _)| entry == name).unwrap();
        let idle = clip("Cafe_Idle");
        let walk = clip("Cafe_Walk");
        let request = |clip, seconds, generation| PresentationPose {
            sample: Some(crate::Sample { clip, seconds }),
            generation,
            blend: true,
            held: false,
        };
        let mut sampler = PoseSampler::default();
        sampler.sample(&model, request(idle, 0.34, 1), 0.0, false);
        let delta = 1.0 / 60.0;
        let actual = sampler.sample(&model, request(walk, delta, 2), delta, false);
        let expected = model.blended_pose(
            Some((walk, delta)),
            Some(Transition {
                from: crate::Sample {
                    clip: idle,
                    seconds: 0.34,
                },
                progress: delta / (model.clips[walk].duration * 0.35).min(0.18),
            }),
            false,
        );
        assert!(actual.positions == expected.positions);
    }

    #[test]
    fn shrinking_visible_bones_continue_to_blend_across_the_midpoint() {
        let model = Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap();
        let node = model.hierarchy[0].0;
        let mut source = model.node_frame(None);
        let mut target = source.clone();
        source.nodes[node].scale *= 0.04;
        target.nodes[node].scale *= 0.0025;
        source.nodes[node].translation = Vec3::ZERO;
        target.nodes[node].translation = Vec3::X;
        model.blend_nodes(&source, &mut target, 0.499);
        assert!((target.nodes[node].translation.x - 0.4985).abs() < 0.001);
    }

    #[test]
    fn battle_switches_keep_small_accessory_outlines_with_the_skin() {
        let Some(directory) = std::env::var_os("BA_DESKTOP_PETS_IMPORT_CHECK_DIR") else {
            return;
        };
        let Some(path) = std::fs::read_dir(directory)
            .unwrap()
            .flatten()
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("Momoi (Maid)--")
            })
            .map(|entry| entry.path())
        else {
            return;
        };
        let bytes = std::fs::read(path).unwrap();
        let model = Model::load(&bytes).unwrap();
        let document = gltf::Gltf::from_slice_without_validation(&bytes)
            .unwrap()
            .document;
        let part = model
            .surfaces
            .iter()
            .position(|surface| {
                document.nodes().nth(surface.node).unwrap().name()
                    == Some("CH0201_Magazine_Outline")
            })
            .unwrap();
        let height = model.desktop_bounds.max.y - model.desktop_bounds.min.y;
        let find = |name| {
            model
                .clips
                .iter()
                .position(|clip| clip.name == name)
                .unwrap()
        };

        for (from_name, to_name) in [
            ("Move_Ing", "Move_Jump"),
            ("Move_Jump", "Move_Ing"),
            ("Move_Ing", "Move_End_Normal"),
            ("Move_End_Normal", "Normal_Idle"),
        ] {
            let from = find(from_name);
            let to = find(to_name);
            let duration = (0.35 * model.clips[to].duration).min(0.18);
            let request = |clip, seconds, generation| PresentationPose {
                sample: Some(crate::Sample { clip, seconds }),
                generation,
                blend: true,
                held: false,
            };
            let mut checked = 0;
            for phase in [0.19, 0.45, 0.73, 0.99] {
                let mut sampler = PoseSampler::default();
                sampler.sample(
                    &model,
                    request(from, model.clips[from].duration * phase, 1),
                    0.0,
                    true,
                );
                sampler.sample(&model, request(to, 0.0, 2), 0.0, true);
                let before = sampler.sample(
                    &model,
                    request(to, duration * 0.499, 2),
                    duration * 0.499,
                    true,
                );
                let after = sampler.sample(
                    &model,
                    request(to, duration * 0.501, 2),
                    duration * 0.002,
                    true,
                );
                if before.visible[part] && after.visible[part] {
                    let movement = before.positions[part]
                        .iter()
                        .zip(&after.positions[part])
                        .map(|(a, b)| a.distance(*b))
                        .fold(0.0_f32, f32::max);
                    assert!(
                        movement < height * 0.025,
                        "{from_name} -> {to_name} at {phase}: {}",
                        movement / height
                    );
                    checked += 1;
                }
                if from_name == "Move_Ing" && to_name == "Move_Jump" && phase == 0.73 {
                    assert!(before.visible[part] && !before.normals[part].is_empty());
                    assert!(
                        before.normals[part]
                            .iter()
                            .all(|normal| normal.length() < 0.5)
                    );
                }
            }
            assert!(checked > 0, "{from_name} -> {to_name}");
        }
    }

    #[test]
    fn interrupting_a_blend_starts_from_the_displayed_pose() {
        let model = Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap();
        let clip = |name| {
            model
                .clips
                .iter()
                .position(|clip| clip.name == name)
                .unwrap()
        };
        let idle = clip("Normal_Idle");
        let running = clip("Move_Ing");
        let stopping = clip("Move_End_Normal");
        let request = |clip, seconds, generation| PresentationPose {
            sample: Some(crate::Sample { clip, seconds }),
            generation,
            blend: true,
            held: false,
        };
        let mut sampler = PoseSampler::default();
        sampler.sample(&model, request(idle, 0.23, 1), 0.0, true);
        sampler.sample(&model, request(running, 0.0, 2), 0.0, true);
        let before = sampler.sample(&model, request(running, 0.073, 2), 0.063, true);
        let after = sampler.sample(&model, request(stopping, 0.0, 3), 0.0, true);
        assert_eq!(before.visible, after.visible);
        assert_eq!(before.outlined, after.outlined);
        assert!(before.eye.unwrap().distance(after.eye.unwrap()) < 1.0e-6);
        assert!(before.normals.iter().zip(&after.normals).all(|(a, b)| {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.distance(*b) < 1.0e-5)
        }));
        let peak = before
            .positions
            .iter()
            .zip(&after.positions)
            .flat_map(|(from, to)| from.iter().zip(to))
            .map(|(from, to)| from.distance(*to))
            .fold(0.0, f32::max);
        let height = model.desktop_bounds.max.y - model.desktop_bounds.min.y;
        assert!(
            peak / height < 0.001,
            "one frame moved up to {:.1}% of the model height",
            100.0 * peak / height
        );
        #[cfg(windows)]
        {
            let mut renderer = crate::GpuRenderer::new(&model).unwrap();
            let view = crate::View {
                outline: crate::Outline::Mesh(0.6),
                ..crate::View::default()
            };
            let (mut outgoing, mut incoming) = (Vec::new(), Vec::new());
            let (_, outgoing_samples, outgoing_side) = renderer
                .render_pose_fit(&model, &before, view, 384, &mut outgoing)
                .unwrap();
            let (_, incoming_samples, incoming_side) = renderer
                .render_pose_fit(&model, &after, view, 384, &mut incoming)
                .unwrap();
            assert_eq!(
                (outgoing_side, outgoing_samples),
                (incoming_side, incoming_samples)
            );
            let differences = outgoing
                .chunks_exact(4)
                .zip(incoming.chunks_exact(4))
                .filter(|(before, after)| before != after)
                .count();
            let silhouette = outgoing
                .chunks_exact(4)
                .filter(|pixel| pixel[3] != 0)
                .count();
            // Even a repeat draw can differ by a few driver rasterization ties.
            assert!(
                silhouette > 0 && differences * 1000 <= silhouette,
                "the switched frame changed {differences} of {silhouette} model pixels"
            );
        }
    }

    #[test]
    fn releasing_a_held_pet_draws_the_full_destination_face_on_the_first_frame() {
        use crate::{Mode, Motion, Playback};

        let Some(folder) = std::env::var_os("BA_DESKTOP_PETS_IMPORT_CHECK_DIR") else {
            return;
        };
        let entries: Vec<_> = std::fs::read_dir(folder).unwrap().flatten().collect();
        for prefix in ["Ibuki--", "Koyuki (Pajama)--"] {
            let Some(file) = entries
                .iter()
                .find(|file| file.file_name().to_string_lossy().starts_with(prefix))
            else {
                continue;
            };
            let bytes = std::fs::read(file.path()).unwrap();
            let model = Model::load(&bytes).unwrap();
            let document = gltf::Gltf::from_slice_without_validation(&bytes)
                .unwrap()
                .document;
            let face_nodes: Vec<_> = document
                .nodes()
                .map(|node| {
                    node.name()
                        .is_some_and(|name| name.to_ascii_lowercase().contains("face"))
                })
                .collect();
            let face_parts: Vec<_> = model
                .surfaces
                .iter()
                .enumerate()
                .filter_map(|(index, part)| {
                    (face_nodes[part.node] && !part.collapsed_morphs.is_empty()).then_some(index)
                })
                .collect();
            assert!(!face_parts.is_empty(), "{prefix}");
            let modes: &[Mode] = if prefix == "Ibuki--" {
                &[Mode::Cafe, Mode::Battle, Mode::Formation]
            } else {
                &[Mode::Cafe, Mode::Formation]
            };
            for &mode in modes {
                let mut playback = Playback::new(&model, mode, 1);
                assert_eq!(playback.mode(), mode);
                let mut motion = Motion::new(Vec2::new(400.0, 300.0), 1);
                motion.drag_start(&mut playback);
                for _ in 0..375 {
                    playback.tick(1.0 / 125.0);
                }
                let mut sampler = PoseSampler::default();
                let held = sampler.sample(&model, playback.presentation_pose(0.0), 0.0, true);
                motion.drag_end(100.0, &[], &mut playback);
                let dropped = playback.sample().unwrap();
                let idle = model.pose(Some((dropped.clip, dropped.seconds)));
                assert!(
                    face_parts
                        .iter()
                        .any(|&i| held.visible[i] && !idle.visible[i])
                );
                assert!(
                    face_parts
                        .iter()
                        .any(|&i| !held.visible[i] && idle.visible[i])
                );

                for frame in 1..=12 {
                    let dt = 1.0 / 60.0;
                    playback.tick(dt);
                    let request = playback.presentation_pose(0.0);
                    let rendered = sampler.sample(&model, request, dt, true);
                    let target = request.sample.unwrap();
                    let target = model.node_frame(Some((target.clip, target.seconds)));
                    let mut expected = sampler.displayed.clone().unwrap();
                    for &i in &face_parts {
                        let node = model.surfaces[i].node;
                        expected.nodes[node]
                            .morphs
                            .clone_from(&target.nodes[node].morphs);
                    }
                    let expected = model.build_pose(&expected.nodes, expected.clip, true);
                    for &i in &face_parts {
                        assert!(
                            rendered.visible[i] == expected.visible[i]
                                && rendered.positions[i] == expected.positions[i]
                                && rendered.normals[i] == expected.normals[i],
                            "{prefix} {mode:?} release frame {frame}, face primitive {i}: rendered {:?}, expected {:?}",
                            rendered.part_bounds[i],
                            expected.part_bounds[i]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn bone_visibility_uses_bind_scale_and_ignores_ordinary_small_parts() {
        let bind = 0.02;
        assert!(!collapsed(Mat4::from_scale(Vec3::splat(bind)), bind));
        assert!(collapsed(Mat4::from_scale(Vec3::splat(bind * 0.001)), bind));
        assert!(!collapsed(Mat4::from_scale(Vec3::splat(bind * 0.01)), bind));
    }

    #[test]
    fn matching_ancestor_and_child_unit_changes_switch_as_one_pose() {
        let node = |scale| NodePose {
            scale: Vec3::splat(scale),
            rotation: Quat::IDENTITY,
            translation: Vec3::ZERO,
            morphs: Vec::new(),
            binary_morph_keys: None,
        };
        let hierarchy = [(0, None), (1, Some(0)), (2, Some(1))];
        let previous = [node(0.01), node(1.0), node(100.0)];
        let compensated = [node(0.001), node(1.0), node(1000.0)];
        assert!(compensating_scales(&hierarchy, &previous, &compensated));
        let growing = [node(0.001), node(1.0), node(200.0)];
        assert!(!compensating_scales(&hierarchy, &previous, &growing));
    }

    #[test]
    fn reisa_mouth_morph_skips_the_hull_only_at_the_hidden_endpoint() {
        let model = Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap();
        let (index, part) = model
            .surfaces
            .iter()
            .enumerate()
            .find(|(_, part)| {
                !part.collapsed_morphs.is_empty() && model.visibility.includes(part.node, None)
            })
            .expect("Reisa has an independently animated collapsing mouth part");
        let target = part.collapsed_morphs[0];
        let mut open = model.node_frame(None);
        open.nodes[part.node].morphs = vec![0.0; part.morphs.len()];
        open.nodes[part.node].binary_morph_keys = Some(vec![false; part.morphs.len()].into());
        let mut closed = open.clone();
        closed.nodes[part.node].morphs[target] = 1.0;
        let mut blended = closed.clone();
        open.held = true;
        model.blend_nodes(&open, &mut blended, 0.5);
        assert_eq!(blended.nodes[part.node].morphs[target], 0.5);
        let halfway = model.build_pose(&blended.nodes, None, true);
        assert!(halfway.outlined[index] && !halfway.normals[index].is_empty());
        let hidden = model.build_pose(&closed.nodes, None, true);
        assert!(!hidden.outlined[index] && hidden.normals[index].is_empty());
        assert!(!hidden.visible[index] && hidden.positions[index].is_empty());
    }
}

fn compensating_scales(
    hierarchy: &[(usize, Option<usize>)],
    previous: &[NodePose],
    next: &[NodePose],
) -> bool {
    let uniform = |scale: Vec3| {
        scale.x > 1.0e-12
            && scale.is_finite()
            && (scale - Vec3::splat(scale.x)).abs().max_element() <= scale.x * 1.0e-4
    };
    let ratio = |index: usize| {
        let from = previous[index].scale;
        let to = next[index].scale;
        (uniform(from) && uniform(to)).then(|| to.x / from.x)
    };
    let mut parents = vec![None; next.len()];
    for &(index, parent) in hierarchy {
        parents[index] = parent;
    }
    hierarchy.iter().any(|&(index, parent)| {
        let Some(child) = ratio(index).filter(|child| !(0.25..=4.0).contains(child)) else {
            return false;
        };
        std::iter::successors(parent, |&node| parents[node])
            .filter_map(ratio)
            .any(|ancestor| {
                !(0.25..=4.0).contains(&ancestor) && (ancestor * child - 1.0).abs() < 0.001
            })
    })
}

fn read_skin(skin: gltf::Skin<'_>, buffers: &[buffer::Data]) -> Skin {
    let mut inverse = skin
        .reader(|buffer| buffers.get(buffer.index()).map(|b| b.0.as_slice()))
        .read_inverse_bind_matrices();
    let joints = skin
        .joints()
        .map(|node| {
            let inverse_bind = inverse
                .as_mut()
                .and_then(Iterator::next)
                .map(|matrix| Mat4::from_cols_array_2d(&matrix))
                .unwrap_or(Mat4::IDENTITY);
            (node.index(), inverse_bind)
        })
        .collect();
    Skin {
        joints,
        rest_scale: Vec::new(),
    }
}

fn read_surface(
    primitive: gltf::Primitive<'_>,
    node: usize,
    skin: Option<usize>,
    buffers: &[buffer::Data],
    name: &str,
) -> Result<Option<Surface>> {
    let mode = primitive.mode();
    if !matches!(
        mode,
        Mode::Triangles | Mode::TriangleStrip | Mode::TriangleFan
    ) {
        return Ok(None);
    }
    let reader = primitive.reader(|buffer| buffers.get(buffer.index()).map(|b| b.0.as_slice()));
    let positions = primitive
        .get(&gltf::Semantic::Positions)
        .and_then(|accessor| vectors::<3>(accessor, buffers))
        .ok_or("A mesh is missing valid positions.")?;
    let count = positions.len();
    let indices: Vec<u32> = reader
        .read_indices()
        .map(|values| values.into_u32().collect())
        .unwrap_or_else(|| (0..count as u32).collect());
    if indices.iter().any(|&index| index as usize >= count) {
        return Err("A triangle index exceeds the mesh vertex count.".into());
    }
    let mut triangles = triangulate(&indices, mode);
    if triangles.is_empty() {
        return Ok(None);
    }

    let material = primitive.material();
    let base = material.pbr_metallic_roughness();
    let texture_info = base.base_color_texture();
    let transform = texture_info
        .as_ref()
        .and_then(gltf::texture::Info::texture_transform);
    let uv_set = transform
        .as_ref()
        .and_then(gltf::texture::TextureTransform::tex_coord)
        .unwrap_or_else(|| {
            texture_info
                .as_ref()
                .map_or(0, gltf::texture::Info::tex_coord)
        });
    let mut uv = primitive
        .get(&gltf::Semantic::TexCoords(uv_set))
        .and_then(|accessor| vectors::<2>(accessor, buffers))
        .map(Vec::into_iter);
    let mut colors = reader.read_colors(0).map(|values| values.into_rgba_f32());
    let mut joints = reader.read_joints(0).map(|values| values.into_u16());
    let mut weights = reader.read_weights(0).map(|values| values.into_f32());
    let mut joints_second = reader.read_joints(1).map(|values| values.into_u16());
    let mut weights_second = reader.read_weights(1).map(|values| values.into_f32());

    let mut points = Vec::with_capacity(count);
    // Raw joint weights are only needed while deduplicating influence groups.
    // Keep them out of the vertex array visited on every animation frame.
    let mut skinning = Vec::with_capacity(count);
    for position in positions.into_iter().map(Vec3::from_array) {
        if !position.is_finite() {
            return Err("A mesh contains a non-finite vertex position.".into());
        }
        let mut uv = next(&mut uv).map(Vec2::from_array).unwrap_or(Vec2::ZERO);
        if let Some(transform) = &transform {
            uv = Vec2::from_array(transform.offset())
                + Vec2::from_angle(transform.rotation())
                    .rotate(uv * Vec2::from_array(transform.scale()));
        }
        skinning.push(
            next(&mut joints)
                .zip(next(&mut weights))
                .map(|(first, weights)| {
                    let mut indices = [0; 8];
                    let mut combined = [0.0; 8];
                    indices[..4].copy_from_slice(&first);
                    combined[..4].copy_from_slice(&weights);
                    if let Some((second, weights)) =
                        next(&mut joints_second).zip(next(&mut weights_second))
                    {
                        indices[4..].copy_from_slice(&second);
                        combined[4..].copy_from_slice(&weights);
                    }
                    (indices, combined)
                }),
        );
        points.push(Vertex {
            position,
            normal: Vec3::ZERO,
            uv,
            color: next(&mut colors).map(Vec4::from_array).unwrap_or(Vec4::ONE),
        });
    }
    let morphs: Vec<_> = primitive
        .morph_targets()
        .map(|target| {
            let Some(accessor) = target.positions() else {
                return Ok(vec![Vec3::ZERO; count]);
            };
            let deltas: Vec<_> = vectors::<3>(accessor, buffers)
                .ok_or("Invalid morph target accessor.")?
                .into_iter()
                .map(Vec3::from_array)
                .collect();
            if deltas.len() != count || deltas.iter().any(|delta| !delta.is_finite()) {
                return Err("Invalid morph target positions.".into());
            }
            Ok(deltas)
        })
        .collect::<Result<_>>()?;
    let mut referenced: Vec<_> = triangles
        .iter()
        .flatten()
        .map(|&index| index as usize)
        .collect();
    referenced.sort_unstable();
    referenced.dedup();
    let mut used_joints: Vec<_> = referenced
        .iter()
        .filter_map(|&index| skinning[index])
        .flat_map(|(joints, weights)| joints.into_iter().zip(weights))
        .filter_map(|(joint, weight)| (weight > 0.0).then_some(joint as usize))
        .collect();
    used_joints.sort_unstable();
    used_joints.dedup();
    let extent = |deltas: Option<&[Vec3]>| {
        let (min, max) = referenced.iter().fold(
            (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
            |(min, max), &index| {
                let p = points[index].position + deltas.map_or(Vec3::ZERO, |deltas| deltas[index]);
                (min.min(p), max.max(p))
            },
        );
        (max - min).length_squared()
    };
    let base_extent = extent(None);
    let collapsed_morphs = morphs
        .iter()
        .enumerate()
        .filter_map(|(index, deltas)| {
            (base_extent > 1.0e-12 && extent(Some(deltas)) <= base_extent * 1.0e-10)
                .then_some(index)
        })
        .collect();
    let mut remap = vec![u32::MAX; count];
    for (index, &original) in referenced.iter().enumerate() {
        remap[original] = index as u32;
    }
    for triangle in &mut triangles {
        *triangle = triangle.map(|original| remap[original as usize]);
    }
    let mut points: Vec<_> = points
        .into_iter()
        .enumerate()
        .filter_map(|(index, point)| (remap[index] != u32::MAX).then_some(point))
        .collect();
    welded_normals(&mut points, &triangles);
    let morphs = morphs
        .into_iter()
        .map(|deltas| referenced.iter().map(|&index| deltas[index]).collect())
        .collect();
    let mut influence_groups = Vec::new();
    let mut groups = HashMap::new();
    let vertex_groups = if skin.is_none() {
        Vec::new()
    } else {
        referenced
            .iter()
            .map(|&index| {
                let (joints, weights) = skinning[index]?;
                let mut influences: Vec<_> = joints
                    .into_iter()
                    .zip(weights)
                    .filter(|&(_, weight)| weight > 0.0 && weight.is_finite())
                    .collect();
                if influences.is_empty() {
                    return None;
                }
                influences.sort_unstable_by_key(|&(joint, weight)| (joint, weight.to_bits()));
                let key: Vec<_> = influences
                    .iter()
                    .map(|&(joint, weight)| (joint, weight.to_bits()))
                    .collect();
                Some(*groups.entry(key).or_insert_with(|| {
                    let total: f32 = influences.iter().map(|&(_, weight)| weight).sum();
                    let index = influence_groups.len();
                    influence_groups.push(
                        influences
                            .into_iter()
                            .map(|(joint, weight)| (joint as usize, weight / total))
                            .collect(),
                    );
                    index
                }))
            })
            .collect()
    };

    let texture = texture_info.map(|info| {
        let texture = info.texture();
        let sampler = texture.sampler();
        (texture.source().index(), sampler.wrap_s(), sampler.wrap_t())
    });
    let alpha = match material.alpha_mode() {
        gltf::material::AlphaMode::Opaque => Alpha::Opaque,
        gltf::material::AlphaMode::Mask => Alpha::Mask(material.alpha_cutoff().unwrap_or(0.5)),
        gltf::material::AlphaMode::Blend => Alpha::Blend,
    };
    Ok(Some(Surface {
        node,
        skin,
        points,
        morphs,
        collapsed_morphs,
        used_joints,
        influence_groups,
        vertex_groups,
        remote_prop: ["weapon", "shield", "bullet", "prop", "effect"]
            .iter()
            .any(|tag| name.contains(tag)),
        body_mesh: !["weapon", "bullet", "halo", "backpack", "prop", "glasses"]
            .iter()
            .any(|tag| name.contains(tag)),
        triangles,
        color: Vec4::from_array(base.base_color_factor()),
        texture,
        alpha,
        double_sided: material.double_sided(),
    }))
}

fn welded_normals(points: &mut [Vertex], triangles: &[[u32; 3]]) {
    use std::collections::HashMap;
    let magnitude = points
        .iter()
        .map(|vertex| vertex.position.abs().max_element())
        .fold(0.0, f32::max)
        .max(0.001);
    let bin = |position: Vec3| {
        (position * (100_000.0 / magnitude))
            .round()
            .as_ivec3()
            .to_array()
    };
    let mut normals = HashMap::<[i32; 3], Vec3>::new();
    for triangle in triangles {
        let [a, b, c] = triangle.map(|index| points[index as usize].position);
        let face = (b - a).cross(c - a);
        for point in [a, b, c] {
            *normals.entry(bin(point)).or_default() += face;
        }
    }
    for vertex in points {
        vertex.normal = normals
            .get(&bin(vertex.position))
            .copied()
            .unwrap_or_default()
            .normalize_or_zero();
    }
}

fn vectors<const SIZE: usize>(
    accessor: gltf::Accessor<'_>,
    buffers: &[buffer::Data],
) -> Option<Vec<[f32; SIZE]>>
where
    [f32; SIZE]: Item,
    [u8; SIZE]: Item,
    [i8; SIZE]: Item,
    [u16; SIZE]: Item,
    [i16; SIZE]: Item,
{
    if accessor.dimensions().multiplicity() != SIZE {
        return None;
    }
    let data = |buffer: gltf::Buffer<'_>| {
        buffers
            .get(buffer.index())
            .map(|buffer| buffer.0.as_slice())
    };
    let normalized = accessor.normalized();
    macro_rules! integers {
        ($component:ty, $maximum:literal) => {
            Iter::<[$component; SIZE]>::new(accessor, data)?
                .map(|value| {
                    value.map(|value| {
                        let value = f32::from(value);
                        if normalized {
                            (value / $maximum).max(-1.0)
                        } else {
                            value
                        }
                    })
                })
                .collect()
        };
    }
    Some(match accessor.data_type() {
        DataType::F32 => Iter::<[f32; SIZE]>::new(accessor, data)?.collect(),
        DataType::U8 => integers!(u8, 255.0),
        DataType::I8 => integers!(i8, 127.0),
        DataType::U16 => integers!(u16, 65535.0),
        DataType::I16 => integers!(i16, 32767.0),
        DataType::U32 => return None,
    })
}

fn next<I: Iterator>(iter: &mut Option<I>) -> Option<I::Item> {
    iter.as_mut().and_then(Iterator::next)
}

fn triangulate(indices: &[u32], mode: Mode) -> Vec<[u32; 3]> {
    match mode {
        Mode::Triangles => indices
            .chunks_exact(3)
            .map(|v| [v[0], v[1], v[2]])
            .collect(),
        Mode::TriangleFan => indices
            .get(1..)
            .unwrap_or_default()
            .windows(2)
            .map(|v| [indices[0], v[0], v[1]])
            .collect(),
        Mode::TriangleStrip => indices
            .windows(3)
            .enumerate()
            .map(|(i, v)| {
                if i % 2 == 0 {
                    [v[0], v[1], v[2]]
                } else {
                    [v[1], v[0], v[2]]
                }
            })
            .collect(),
        _ => Vec::new(),
    }
}

impl Texture {
    fn decode(image: gltf::image::Data) -> Result<Self> {
        let pixels: Vec<[u8; 4]> = match image.format {
            Format::R8 => image.pixels.iter().map(|&v| [v, v, v, 255]).collect(),
            Format::R8G8 => image
                .pixels
                .chunks_exact(2)
                .map(|v| [v[0], v[0], v[0], v[1]])
                .collect(),
            Format::R8G8B8 => image
                .pixels
                .chunks_exact(3)
                .map(|v| [v[0], v[1], v[2], 255])
                .collect(),
            Format::R8G8B8A8 => image
                .pixels
                .chunks_exact(4)
                .map(|v| [v[0], v[1], v[2], v[3]])
                .collect(),
            Format::R16 => image
                .pixels
                .chunks_exact(2)
                .map(|v| {
                    let x = sample_16(v);
                    [x, x, x, 255]
                })
                .collect(),
            Format::R16G16 => image
                .pixels
                .chunks_exact(4)
                .map(|v| {
                    let x = sample_16(v);
                    [x, x, x, sample_16(&v[2..])]
                })
                .collect(),
            Format::R16G16B16 => image
                .pixels
                .chunks_exact(6)
                .map(|v| [sample_16(v), sample_16(&v[2..]), sample_16(&v[4..]), 255])
                .collect(),
            Format::R16G16B16A16 => image
                .pixels
                .chunks_exact(8)
                .map(|v| {
                    [
                        sample_16(v),
                        sample_16(&v[2..]),
                        sample_16(&v[4..]),
                        sample_16(&v[6..]),
                    ]
                })
                .collect(),
            _ => return Err("The GLB uses an unsupported texture format.".into()),
        };
        Ok(Self {
            width: image.width as usize,
            height: image.height as usize,
            pixels: std::sync::OnceLock::from(pixels.into_flattened()),
            backup: Vec::new(),
        })
    }

    pub(crate) fn pixels(&self) -> &[u8] {
        self.pixels.get_or_init(|| {
            // Only a buffer generated above can reach this branch.
            miniz_oxide::inflate::decompress_to_vec_with_limit(
                &self.backup,
                self.width * self.height * 4,
            )
            .expect("in-memory texture backup must round-trip")
        })
    }

    pub(crate) fn sample(
        &self,
        uv: Vec2,
        horizontal: WrappingMode,
        vertical: WrappingMode,
    ) -> Vec4 {
        let x = (wrap(uv.x, horizontal) * self.width as f32) as usize;
        let y = (wrap(uv.y, vertical) * self.height as f32) as usize;
        let rgba = self.pixels().as_chunks::<4>().0
            [y.min(self.height - 1) * self.width + x.min(self.width - 1)];
        Vec4::from_array(rgba.map(|v| f32::from(v) / 255.0))
    }
}

fn sample_16(bytes: &[u8]) -> u8 {
    (u16::from_ne_bytes([bytes[0], bytes[1]]) >> 8) as u8
}

fn wrap(value: f32, mode: WrappingMode) -> f32 {
    match mode {
        WrappingMode::ClampToEdge => value.clamp(0.0, 1.0),
        WrappingMode::Repeat => value.rem_euclid(1.0),
        WrappingMode::MirroredRepeat => 1.0 - (1.0 - value.rem_euclid(2.0)).abs(),
    }
}

#[cfg(test)]
mod texture_backup_tests {
    use super::*;
    #[test]
    fn uploaded_textures_recover_losslessly_for_software_rendering() {
        let mut model = Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap();
        let before: Vec<_> = model.textures.iter().map(|t| t.pixels().to_vec()).collect();
        model.compact_uploaded_textures();
        assert!(model.textures.iter().any(|t| t.pixels.get().is_none()));
        for (texture, pixels) in model.textures.iter().zip(before) {
            assert_eq!(texture.pixels(), pixels.as_slice());
        }
    }
}
