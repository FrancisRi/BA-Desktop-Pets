use ba_desktop_pets_core::{Action, Mode, Motion, Playback, WorkArea};
use glam::Vec2;

#[derive(Clone, Copy, Debug)]
pub(super) struct Placement {
    pub shift: Vec2,
    pub scale: f32,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            shift: Vec2::ZERO,
            scale: 1.0,
        }
    }
}

impl Placement {
    pub fn map(self, point: Vec2, anchor: Vec2) -> Vec2 {
        anchor + (point - anchor) * self.scale + self.shift
    }
}

pub(super) fn contains(outer: WorkArea, inner: WorkArea) -> bool {
    outer.contains(inner.min) && outer.contains(inner.max)
}

fn covered(areas: &[WorkArea], bounds: WorkArea) -> bool {
    if areas.iter().any(|&area| contains(area, bounds)) {
        return true;
    }
    // Verify each horizontal strip of a rectangle, allowing adjoining work areas
    // to share its width without treating gaps or taskbars as usable pixels.
    let mut top = bounds.min.y;
    while top < bounds.max.y {
        let mut bottom = bounds.max.y;
        for edge in areas.iter().flat_map(|area| [area.min.y, area.max.y]) {
            if edge > top {
                bottom = bottom.min(edge);
            }
        }
        let mut right = bounds.min.x;
        for area in areas {
            if area.min.y <= top && area.max.y >= bottom && area.min.x <= right {
                right = right.max(area.max.x);
            }
        }
        if right < bounds.max.x {
            return false;
        }
        top = bottom;
    }
    true
}

pub(super) fn fit(areas: &[WorkArea], bounds: WorkArea, anchor: Vec2) -> Placement {
    let unchanged = Placement::default();
    if areas.is_empty() || covered(areas, bounds) {
        return unchanged;
    }
    let Some(area) = super::nearest_work_area(areas, anchor) else {
        return unchanged;
    };
    // The resting outline already limits the anchor. Animated pixels past the
    // floor are clipped at presentation, even if they would make the frame
    // too tall to fit.
    let bounds = if anchor.y <= area.max.y && bounds.max.y > area.max.y {
        let clipped = WorkArea {
            max: Vec2::new(bounds.max.x, area.max.y.max(bounds.min.y)),
            ..bounds
        };
        if covered(areas, clipped) {
            return unchanged;
        }
        clipped
    } else {
        bounds
    };
    let size = (bounds.max - bounds.min).max(Vec2::ONE);
    let scale = ((area.max - area.min) / size).min_element().min(1.0);
    if scale == 1.0 {
        return Placement {
            shift: Vec2::new(0.0, (area.min.y - bounds.min.y).max(0.0)),
            scale,
        };
    }
    let low = anchor + (bounds.min - anchor) * scale;
    let high = anchor + (bounds.max - anchor) * scale;
    let min_shift = area.min - low;
    let max_shift = (area.max - high).max(min_shift);
    Placement {
        shift: Vec2::ZERO.clamp(min_shift, max_shift),
        scale,
    }
}

pub(super) fn drag_anchor(
    areas: &[WorkArea],
    desired: Vec2,
    outline: impl Fn(Vec2) -> Option<WorkArea>,
) -> Vec2 {
    let Some(area) = super::nearest_work_area(areas, desired) else {
        return desired;
    };
    let desktop = areas.iter().fold(area, |desktop, area| WorkArea {
        min: desktop.min.min(area.min),
        max: desktop.max.max(area.max),
    });
    let desired = desired.clamp(desktop.min, desktop.max);
    let mut point = desired.clamp(area.min, area.max);
    // As the anchor moves, perspective changes the projected resting outline.
    // Re-evaluate at the clamped point, just as for the original GL renderer.
    for _ in 0..5 {
        let Some(bounds) = outline(point) else { break };
        let min = desktop.min + (point - bounds.min).max(Vec2::ZERO);
        // Feet can sit above the reference origin of an imported rest pose.
        // Keep that signed offset so they can still reach the floor.
        let extent = Vec2::new((bounds.max.x - point.x).max(0.0), bounds.max.y - point.y);
        let right = desktop.max.x - extent.x;
        let next = areas
            .iter()
            .filter_map(|area| {
                let low = min.max(area.min);
                let high = Vec2::new(right.min(area.max.x), area.max.y - extent.y);
                low.cmple(high).all().then(|| {
                    let target = if desired.y >= area.max.y {
                        Vec2::new(desired.x, high.y)
                    } else {
                        desired
                    };
                    target.clamp(low, high)
                })
            })
            .min_by(|a, b| {
                a.distance_squared(desired)
                    .total_cmp(&b.distance_squared(desired))
            });
        let Some(next) = next else { break };
        let settled = point.distance_squared(next) <= 0.0001;
        point = next;
        if settled {
            break;
        }
    }
    point
}

#[derive(Clone, Copy, PartialEq)]
struct PlacementKey {
    anchor: Vec2,
    yaw: f32,
    zoom: f32,
    idle_clip: Option<usize>,
}

#[derive(Default)]
pub(super) struct PresentationPlacement {
    cached: Option<(PlacementKey, Vec2)>,
}

impl PresentationPlacement {
    pub fn anchor(
        &mut self,
        areas: &[WorkArea],
        motion: &Motion,
        playback: &Playback,
        mut anchor: Vec2,
        render_yaw: f32,
    ) -> Vec2 {
        let stable_yaw = motion.manual_placement_yaw().or_else(|| {
            (playback.mode() == Mode::Cafe && playback.action() == Action::Idle)
                .then(|| motion.gaze_placement_yaw())
                .flatten()
        });
        let key = stable_yaw.map(|yaw| PlacementKey {
            anchor,
            yaw,
            zoom: motion.zoom,
            idle_clip: playback.idle_clip(),
        });
        if let Some((_, position)) = self.cached.filter(|(cached, _)| Some(*cached) == key) {
            return position;
        }
        if areas.iter().any(|area| {
            anchor.x >= area.min.x
                && anchor.x <= area.max.x
                && anchor.y >= area.min.y
                && anchor.y <= area.max.y + 1.0
        }) {
            let yaw = stable_yaw.unwrap_or(render_yaw);
            anchor = drag_anchor(areas, anchor, |point| {
                motion.placement_outline(point, playback, yaw)
            });
        }
        self.cached = key.map(|key| (key, anchor));
        anchor
    }
}

pub(super) fn supported_columns(pixels: &[u8], width: usize, bounds: WorkArea) -> (f32, f32) {
    let rows = pixels.chunks_exact(width * 4);
    let coverage = |x: usize| {
        rows.clone()
            .skip(bounds.min.y as usize)
            .take((bounds.max.y - bounds.min.y) as usize)
            .filter(|row| row[x * 4 + 3] >= 16)
            .take(4)
            .count()
    };
    column_edges(bounds, coverage)
}

pub(super) fn column_edges(
    bounds: WorkArea,
    coverage: impl Fn(usize) -> usize + Copy,
) -> (f32, f32) {
    let columns = bounds.min.x as usize..bounds.max.x as usize;
    let left = connected_edge(columns.clone(), coverage).map_or(bounds.min.x, |x| x as f32);
    let right = connected_edge(columns.rev(), coverage).map_or(bounds.max.x, |x| x as f32 + 1.0);
    (left, right)
}

fn connected_edge(
    columns: impl Iterator<Item = usize>,
    coverage: impl Fn(usize) -> usize,
) -> Option<usize> {
    let mut start = None;
    let mut gap = 0;
    for x in columns {
        let count = coverage(x);
        if count == 0 {
            gap += 1;
        } else {
            if gap > 8 || start.is_none() {
                start = Some(x);
            }
            gap = 0;
            if count >= 4 {
                return start;
            }
        }
    }
    None
}

pub(super) fn crop_to_screens(pixels: &mut [u8], surface: WorkArea, areas: &[WorkArea]) {
    if areas.is_empty() || areas.iter().any(|&area| contains(area, surface)) {
        return;
    }
    let width = (surface.max.x - surface.min.x) as usize;
    for (row, pixels) in pixels.chunks_exact_mut(width * 4).enumerate() {
        crop_row(pixels, surface.min.x, surface.min.y + row as f32, areas);
    }
}

pub(super) fn crop_row(pixels: &mut [u8], x: f32, y: f32, areas: &[WorkArea]) {
    let width = pixels.len() / 4;
    let mut previous = 0;
    // Work areas arrive in left-to-right order so overlapping spans merge.
    for area in areas {
        if y >= area.min.y && y < area.max.y {
            let left = ((area.min.x - x) as usize).min(width);
            let right = ((area.max.x - x) as usize).min(width);
            if left > previous {
                pixels[previous * 4..left * 4].fill(0);
            }
            previous = previous.max(right);
        }
    }
    pixels[previous * 4..].fill(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imported_resting_feet_can_reach_the_taskbar_clearance() {
        use ba_desktop_pets_core::{DesktopView, Model, Outline, View};
        let directory = std::env::var_os("BA_DESKTOP_PETS_FLOOR_MODEL_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets")
            });
        let areas = [box_at(0.0, 0.0, 2560.0, 1390.0)];
        let limits = [box_at(0.0, 0.0, 2560.0, 1382.0)];
        let mut failures = Vec::new();
        let mut count = 0;
        for entry in std::fs::read_dir(directory).unwrap().flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("glb") {
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy();
            let model = Model::load(&std::fs::read(&path).unwrap()).unwrap();
            for mode in [Mode::Cafe, Mode::Battle, Mode::Formation] {
                let playback = Playback::new(&model, mode, 1);
                for zoom in [0.45, 1.1664001, 1.65] {
                    let wanted = Vec2::new(1700.0, limits[0].max.y);
                    let mut motion = Motion::new(wanted, 1).with_model_bounds(&model);
                    motion.zoom = zoom;
                    motion.desktop_view(DesktopView::new(&areas, wanted, zoom));
                    motion.measure_placement(&model, &playback);
                    let at = PresentationPlacement::default()
                        .anchor(&limits, &motion, &playback, wanted, 0.0);
                    let camera = DesktopView::new(&areas, at, zoom).unwrap();
                    let pose = model.pose(playback.idle_clip().map(|clip| (clip, 0.0)));
                    let view = View {
                        desktop: Some(camera),
                        pitch: -5.0_f32.to_radians(),
                        outline: Outline::Mesh(0.9),
                        ..View::default()
                    };
                    let mut pixels = Vec::new();
                    let (projection, side) = model
                        .render_pose_fit(&pose, view, camera.surface_size(), &mut pixels)
                        .unwrap();
                    let origin = camera.surface_origin(side) + projection.offset;
                    crop_to_screens(
                        &mut pixels,
                        WorkArea {
                            min: origin,
                            max: origin + Vec2::splat(side as f32),
                        },
                        &limits,
                    );
                    let bottom = pixels
                        .chunks_exact(side as usize * 4)
                        .rposition(|row| row.chunks_exact(4).any(|p| p[3] >= 16))
                        .unwrap();
                    let gap = areas[0].max.y
                        - (camera.surface_origin(side).y
                            + projection.offset.y
                            + bottom as f32
                            + 1.0);
                    count += 1;
                    if !(5.0..=12.0).contains(&gap) {
                        failures.push(format!("{name} {mode:?} {zoom}: gap {gap}"));
                    }
                }
            }
        }
        println!("Checked {count} model/mode/zoom combinations");
        assert!(count > 0);
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn ibuki_can_turn_at_the_right_edge_without_its_tail_moving_the_body() {
        use ba_desktop_pets_core::{DesktopView, Environment, Look, Model};
        let Some(directory) = std::env::var_os("BA_DESKTOP_PETS_IMPORT_CHECK_DIR") else {
            return;
        };
        let Some(entry) = std::fs::read_dir(directory)
            .unwrap()
            .flatten()
            .find(|entry| entry.file_name().to_string_lossy().starts_with("Ibuki--"))
        else {
            return;
        };
        let model = Model::load(&std::fs::read(entry.path()).unwrap()).unwrap();
        let areas = [box_at(0.0, 0.0, 2560.0, 1372.0)];
        let corner = areas[0].max;
        for look in [Look::Smooth, Look::Threshold] {
            let mut motion = Motion::new(corner, 1).with_model_bounds(&model);
            let mut playback = Playback::new(&model, Mode::Cafe, 1);
            let mut placement = PresentationPlacement::default();
            motion.zoom = 1.15;
            motion.settings.wandering = false;
            motion.settings.look = look;
            motion.desktop_view(DesktopView::new(&areas, corner, motion.zoom));
            motion.measure_placement(&model, &playback);
            let front = placement.anchor(&areas, &motion, &playback, corner, 0.0);
            motion.position = front;
            let eyes = front - Vec2::Y * 180.0;
            let mut env = Environment {
                cursor: eyes - Vec2::X * 160.0,
                eyes: Some(eyes),
                idle: 0.0,
                active: 7.0,
                areas: &areas,
                windows: &[],
                peers: &[],
            };
            for _ in 0..240 {
                motion.tick(0.008, 110.0, &env, &mut playback);
                let placed = placement.anchor(
                    &areas,
                    &motion,
                    &playback,
                    motion.render_position(0.0),
                    motion.display_yaw(),
                );
                assert!(
                    (placed.x - front.x).abs() < 0.01,
                    "turning shifted {front:?} to {placed:?}"
                );
            }
            assert!(motion.yaw < -1.4);
            assert!(
                motion
                    .placement_outline(front, &playback, motion.yaw)
                    .unwrap()
                    .max
                    .x
                    > corner.x + 25.0
            );

            motion.settings.look = Look::Off;
            motion.tick(0.008, 110.0, &env, &mut playback);
            assert!(
                placement
                    .anchor(&areas, &motion, &playback, front, motion.yaw)
                    .distance(front)
                    < 0.01
            );
            motion.settings.look = look;
            env.cursor = eyes + Vec2::Y * 100.0;
            for _ in 0..240 {
                motion.tick(0.008, 110.0, &env, &mut playback);
                let placed = placement.anchor(
                    &areas,
                    &motion,
                    &playback,
                    motion.render_position(0.0),
                    motion.display_yaw(),
                );
                assert!((placed.x - front.x).abs() < 0.01);
            }
            assert!(motion.yaw.abs() < 0.05);
            assert!(motion.rotate(Vec2::new(-1.57, 0.0)));
            let rotated = placement.anchor(&areas, &motion, &playback, front, motion.yaw);
            assert!(
                rotated.distance(front) < 0.01,
                "manual rotation should keep the resting position"
            );
        }
    }

    fn box_at(x: f32, y: f32, width: f32, height: f32) -> WorkArea {
        WorkArea {
            min: Vec2::new(x, y),
            max: Vec2::new(x + width, y + height),
        }
    }

    #[test]
    fn presentation_keeps_the_top_in_view_and_leaves_side_and_floor_clipping_to_the_surface() {
        let areas = [box_at(0.0, 0.0, 1920.0, 1032.0)];
        for (x, y) in [
            (-100.0, -100.0),
            (1750.0, -100.0),
            (-60.0, 950.0),
            (1780.0, 950.0),
        ] {
            let shape = box_at(x, y, 300.0, 380.0);
            let fixed = fit(&areas, shape, shape.max);
            assert_eq!(fixed.scale, 1.0);
            assert_eq!(fixed.shift, Vec2::new(0.0, (-y).max(0.0)));
        }
    }

    #[test]
    fn connected_displays_share_space_but_missing_rows_and_gaps_do_not() {
        let areas = [
            box_at(-80.0, 0.0, 80.0, 80.0),
            box_at(0.0, 0.0, 100.0, 100.0),
        ];
        let shape = box_at(-20.0, 35.0, 40.0, 40.0);
        assert_eq!(fit(&areas, shape, Vec2::ZERO).shift, Vec2::ZERO);
        let clipped = box_at(-20.0, 55.0, 40.0, 40.0);
        assert_eq!(fit(&areas, clipped, Vec2::new(3.0, 82.0)).shift, Vec2::ZERO);
        let oversized = box_at(8.0, -40.0, 30.0, 160.0);
        let anchor = oversized.max;
        let result = fit(&areas, oversized, anchor);
        assert_eq!(result.scale, 0.625);
        assert!(contains(
            areas[1],
            WorkArea {
                min: result.map(oversized.min, anchor),
                max: result.map(oversized.max, anchor)
            }
        ));
    }

    #[test]
    fn fully_clears_stray_and_antialiased_pixels_in_gaps_or_reserved_rows() {
        let areas = [box_at(0.0, 0.0, 2.0, 2.0), box_at(3.0, 0.0, 1.0, 1.0)];
        let mut pixels = [1; 4 * 3 * 4];
        crop_to_screens(&mut pixels, box_at(0.0, 0.0, 4.0, 3.0), &areas);
        let alpha: Vec<_> = pixels.chunks_exact(4).map(|p| p[3]).collect();
        assert_eq!(alpha, [1, 1, 0, 1, 1, 1, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn a_thin_connected_outline_keeps_its_edge() {
        assert_eq!(
            connected_edge(0..20, |x| if x >= 16 { 4 } else { 1 }),
            Some(0)
        );
        assert_eq!(
            connected_edge(0..20, |x| match x {
                0 | 12..=15 => 1,
                16.. => 4,
                _ => 0,
            }),
            Some(12)
        );
    }

    #[test]
    fn pushing_a_drag_past_a_side_keeps_its_anchor_fixed() {
        let areas = [box_at(0.0, 0.0, 100.0, 100.0)];
        let outline = |point: Vec2| {
            let width = 15.0 + point.x * 0.05;
            Some(box_at(point.x - width, point.y - 30.0, width * 2.0, 30.0))
        };
        for x in [82.0, 85.0, 96.0, 100.0, 130.0, 88.0] {
            let fitted = drag_anchor(&areas, Vec2::new(x, 85.0), outline);
            assert!((fitted.x - 85.0 / 1.05).abs() < 0.001);
        }
        for x in [-20.0, 0.0, 8.0, 15.0] {
            let fitted = drag_anchor(&areas, Vec2::new(x, 85.0), outline);
            assert!((fitted.x - 15.0 / 0.95).abs() < 0.001);
        }
        assert_eq!(
            drag_anchor(&areas, Vec2::new(70.0, 75.0), outline),
            Vec2::new(70.0, 75.0)
        );
        let adjacent = [areas[0], box_at(100.0, 0.0, 100.0, 100.0)];
        assert_eq!(
            drag_anchor(&adjacent, Vec2::new(100.0, 85.0), outline),
            Vec2::new(100.0, 85.0)
        );
    }

    #[test]
    fn pushing_a_drag_past_the_floor_keeps_the_resting_outline_inside() {
        let areas = [box_at(0.0, 0.0, 100.0, 100.0)];
        let outline = |point: Vec2| {
            let below = 5.0 + point.y * 0.05;
            Some(box_at(point.x - 15.0, point.y - 30.0, 30.0, 30.0 + below))
        };
        for y in [94.0, 100.0, 108.0, 140.0, 96.0] {
            let fitted = drag_anchor(&areas, Vec2::new(50.0, y), outline);
            assert!((fitted.y - 95.0 / 1.05).abs() < 0.001, "{fitted:?}");
        }
        let uneven = [areas[0], box_at(100.0, 0.0, 100.0, 150.0)];
        let fitted = drag_anchor(&uneven, Vec2::new(50.0, 98.0), outline);
        assert!((fitted.y - 95.0 / 1.05).abs() < 0.001);
        for y in [100.0, 110.0, 140.0] {
            let fitted = drag_anchor(&areas, Vec2::new(50.0, y), |point| {
                Some(box_at(point.x - 15.0, point.y - 30.0, 30.0, 25.0))
            });
            assert_eq!(fitted, Vec2::new(50.0, 105.0));
        }
    }

    #[test]
    fn an_animated_component_below_the_floor_does_not_move_or_shrink_the_body() {
        let areas = [box_at(0.0, 0.0, 160.0, 100.0)];
        let anchor = Vec2::new(80.0, 95.0);
        for bottom in [98.0, 107.0, 190.0, 100.0] {
            let frame = box_at(60.0, 54.0, 40.0, bottom - 54.0);
            let placement = fit(&areas, frame, anchor);
            assert_eq!(placement.scale, 1.0);
            assert_eq!(placement.shift, Vec2::ZERO);
        }
        let mut pixels = [255; 4 * 3 * 4];
        crop_to_screens(&mut pixels, box_at(78.0, 98.0, 4.0, 3.0), &areas);
        assert_eq!(&pixels[..32], &[255; 32]);
        assert_eq!(&pixels[32..], &[0; 16]);
    }

    #[test]
    fn right_drag_rotation_keeps_the_edge_anchor_after_release() {
        use ba_desktop_pets_core::{DesktopView, Model};
        let model = Model::load(include_bytes!("../../../../assets/Reisa.glb")).unwrap();
        let areas = [box_at(0.0, 0.0, 1920.0, 1032.0)];
        let mut playback = Playback::new(&model, Mode::Cafe, 1);
        let mut motion = Motion::new(areas[0].max, 1).with_model_bounds(&model);
        motion.desktop_view(DesktopView::new(&areas, motion.position, motion.zoom));
        motion.measure_placement(&model, &playback);
        let mut placement = PresentationPlacement::default();
        let mut anchor = |motion: &Motion, playback: &Playback| {
            placement.anchor(
                &areas,
                motion,
                playback,
                motion.position,
                motion.display_yaw(),
            )
        };
        let original = anchor(&motion, &playback);
        for _ in 0..16 {
            assert!(motion.rotate(Vec2::new(0.15, 0.0)));
            motion.manual_rotation(true, &mut playback);
            assert_eq!(anchor(&motion, &playback), original);
        }
        assert!(motion.yaw > 2.0);
        motion.manual_rotation(false, &mut playback);
        assert_eq!(anchor(&motion, &playback), original);
        motion.drag_start(&mut playback);
        assert_eq!(motion.manual_placement_yaw(), None);
    }
}
