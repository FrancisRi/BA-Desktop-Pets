use ba_desktop_pets_core::WorkArea;
use glam::{Vec2, Vec3};
use std::time::Instant;

#[derive(Clone, Copy)]
pub(super) struct Target {
    pub window: usize,
    pub side: u32,
    pub anchor: Vec2,
    pub bounds: WorkArea,
}

pub(super) struct Follow {
    key: (usize, u32, f32),
    last: Instant,
    first: Vec3,
    smooth: Vec3,
    offset: Vec3,
    below: bool,
}

impl Follow {
    pub fn position(
        state: &mut Option<Self>,
        target: Target,
        size: Vec2,
        area: Option<WorkArea>,
        scale: f32,
        now: Instant,
    ) -> Vec2 {
        // Only the silhouette moves through the filter. Dragging, walking and
        // jumping translate the bubble by exactly the presented frame's delta.
        let min = target.bounds.min - target.anchor;
        let max = target.bounds.max - target.anchor;
        let sample = Vec3::new((min.x + max.x) * 0.5, min.y, max.y);
        let key = (target.window, target.side, scale);
        let follow = match state {
            Some(prev) if prev.key == key && now.duration_since(prev.last).as_secs_f32() < 0.4 => {
                // Exact step of two cascaded low-pass filters for this interval.
                // Keep fractional positions until the final window placement.
                let t = now.duration_since(prev.last).as_secs_f32() / 0.085;
                let decay = (-t).exp();
                let delta = prev.first - sample;
                prev.first = sample + delta * decay;
                prev.smooth = sample + (prev.smooth - sample + delta * t) * decay;
                let band = Vec3::splat(1.25 * scale);
                prev.offset = prev.offset.clamp(prev.smooth - band, prev.smooth + band);
                prev.last = now;
                prev
            }
            _ => state.insert(Self {
                key,
                last: now,
                first: sample,
                smooth: sample,
                offset: sample,
                below: false,
            }),
        };
        let gap = (8.0 * scale).round();
        let above = target.anchor.y + follow.offset.y - gap - size.y;
        let below = target.anchor.y + follow.offset.z + gap;
        let mut pos = Vec2::new(target.anchor.x + follow.offset.x - size.x * 0.5, above);
        if let Some(area) = area {
            // Once below, require extra clearance before returning above.
            let top_room = above - area.min.y;
            let bottom_room = area.max.y - below - size.y;
            let margin = 12.0 * scale;
            follow.below = if follow.below {
                top_room < margin && (bottom_room >= 0.0 || top_room < bottom_room + margin)
            } else {
                top_room < 0.0 && (bottom_room >= 0.0 || bottom_room > top_room + margin)
            };
            if follow.below {
                pos.y = below;
            }
            pos = pos.clamp(area.min, (area.max - size).max(area.min));
        }
        pos.round()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const SIZE: Vec2 = Vec2::new(320., 64.);

    fn target(y: f32, wobble: f32) -> Target {
        let anchor = Vec2::new(500., y);
        Target {
            window: 1,
            side: 512,
            anchor,
            bounds: WorkArea {
                min: anchor + Vec2::new(-60., -200. + wobble),
                max: anchor + Vec2::new(60. + 2. * wobble, 0.),
            },
        }
    }

    #[test]
    fn idle_jitter_is_filtered_without_delaying_drag_or_text_resize() {
        let mut state = None;
        let now = Instant::now();
        let start = Follow::position(&mut state, target(500., 0.), SIZE, None, 1., now);
        assert_eq!(start, Vec2::new(340., 228.));
        for i in 1..=120 {
            let time = now + Duration::from_millis(i * 16);
            let wobble = if i % 2 == 0 { -4. } else { 4. };
            assert_eq!(
                Follow::position(&mut state, target(500., wobble), SIZE, None, 1., time),
                start
            );
        }
        let mut moved = target(600., 0.);
        moved.anchor.x += 500.;
        moved.bounds.min.x += 500.;
        moved.bounds.max.x += 500.;
        let taller = SIZE + Vec2::new(0., 38.);
        let next = Follow::position(
            &mut state,
            moved,
            taller,
            None,
            1.,
            now + Duration::from_millis(1936),
        );
        assert_eq!(next, start + Vec2::new(500., 62.));
    }

    #[test]
    fn pose_change_is_smooth_at_different_refresh_rates_and_resets_on_model_change() {
        for fps in [30, 60, 144] {
            let mut state = None;
            let now = Instant::now();
            let mut previous = Follow::position(&mut state, target(500., 0.), SIZE, None, 1., now);
            for i in 1..=fps {
                let time = now + Duration::from_secs_f64(i as f64 / fps as f64);
                let pos = Follow::position(&mut state, target(500., 60.), SIZE, None, 1., time);
                assert!(pos.y >= previous.y && pos.y <= 288.);
                if i == 1 {
                    assert!(pos.y - previous.y <= 4.);
                }
                if i == fps / 2 {
                    assert!((284.0..=287.).contains(&pos.y));
                }
                previous = pos;
            }
            let other = Target {
                window: 2,
                ..target(500., 0.)
            };
            assert_eq!(
                Follow::position(
                    &mut state,
                    other,
                    SIZE,
                    None,
                    1.,
                    now + Duration::from_secs(1)
                ),
                Vec2::new(340., 228.)
            );
        }
    }

    #[test]
    fn upper_edge_has_clearance_before_switching_back() {
        let mut state = None;
        let area = WorkArea {
            min: Vec2::ZERO,
            max: Vec2::new(800., 700.),
        };
        let mut place = |y| {
            Follow::position(
                &mut state,
                target(y, 0.),
                SIZE,
                Some(area),
                1.,
                Instant::now(),
            )
            .y
        };
        assert_eq!(place(273.), 1.);
        assert_eq!(place(271.), 279.);
        assert_eq!(place(273.), 281.);
        assert_eq!(place(284.), 12.);
        assert_eq!(place(273.), 1.);
    }
}
