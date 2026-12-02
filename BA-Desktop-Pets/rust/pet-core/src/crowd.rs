use crate::desktop_route::clears_peer;
use crate::motion::Obstacle;
use glam::Vec2;
use std::f32::consts::{PI, TAU};

#[derive(Default)]
pub(crate) struct Steering {
    lane: Option<(u64, f32)>,
    heading: Option<f32>,
    scale: f32,
    replan: f32,
    clear_for: f32,
}

pub(crate) struct WalkStep<'a> {
    pub id: u64,
    pub at: Vec2,
    pub radius: f32,
    pub intent: Vec2,
    pub distance: f32,
    pub dt: f32,
    pub peers: &'a [Obstacle],
}

impl Steering {
    pub fn step(&mut self, walk: WalkStep<'_>, allowed: impl Fn(Vec2) -> bool) -> Vec2 {
        let WalkStep {
            id,
            at,
            radius,
            intent,
            distance,
            dt,
            peers,
        } = walk;
        let direction = intent.to_angle();
        let speed = distance / dt;
        let segment_safe = |displacement: Vec2| {
            allowed(at + displacement)
                && peers.iter().all(|peer| {
                    let offset = peer.velocity.length() * dt;
                    let spacing = radius + peer.radius;
                    clears_peer(at, at + displacement, peer.center, spacing + offset)
                        && peer.landing.is_none_or(|landing| {
                            clears_peer(at, at + displacement, landing, spacing)
                        })
                })
        };
        let predicted = |angle: f32, horizon: f32, scale: f32| {
            let velocity = Vec2::from_angle(angle) * (speed * scale);
            peers.iter().all(|peer| {
                let spacing = radius * 1.08 + peer.radius;
                separated(peer.center - at, peer.velocity - velocity, spacing, horizon)
                    && peer
                        .landing
                        .is_none_or(|landing| separated(landing - at, -velocity, spacing, horizon))
            })
        };
        let direct = intent * distance;
        let direct_clear = predicted(direction, 0.60, 1.0) && segment_safe(direct);
        if self.lane.is_none() && direct_clear {
            self.heading = Some(direction);
            self.scale = 1.0;
            return direct;
        }
        let passed = self.lane.is_none_or(|(obstacle, _)| {
            peers
                .iter()
                .find(|peer| peer.id == obstacle)
                .is_none_or(|peer| {
                    let delta = peer.center - at;
                    delta.dot(intent) <= 0.0 || delta.length() > radius + peer.radius + speed * 0.80
                })
        });
        self.clear_for = if direct_clear && passed {
            self.clear_for + dt
        } else {
            0.0
        };
        if self.clear_for >= 0.24 {
            self.lane = None;
        }
        self.replan -= dt;
        if !direct_clear && self.replan <= 0.0 {
            self.replan = 0.08;
            let mut best = None;
            for peer in peers {
                let separation = radius * 1.14 + peer.radius;
                for (center, velocity) in [(peer.center, peer.velocity)]
                    .into_iter()
                    .chain(peer.landing.map(|point| (point, Vec2::ZERO)))
                {
                    let delta = center - at;
                    if delta.dot(intent) < -separation {
                        continue;
                    }
                    for angle in tangents(delta, velocity, separation, speed) {
                        let offset = wrap(angle - direction);
                        let prior = self.lane.map_or(0.0, |(_, angle)| angle);
                        if offset.abs() > 1.75 || prior * offset < 0.0 && !passed {
                            continue;
                        }
                        let candidate = Vec2::from_angle(angle) * distance;
                        if !segment_safe(candidate)
                            || !allowed(at + candidate * (0.22 / dt))
                            || !predicted(angle, 0.60, 1.0)
                        {
                            continue;
                        }
                        let cost = offset.abs() + (offset - prior).abs() * 0.5;
                        if best.is_none_or(|(best_cost, _, _)| cost < best_cost) {
                            best = Some((cost, peer.id, offset));
                        }
                    }
                }
            }
            if let Some((_, peer, offset)) = best {
                self.lane = Some((peer, offset));
            }
        }
        let aim = direction + self.lane.map_or(0.0, |(_, offset)| offset);
        let previous = self.heading.unwrap_or(direction);
        let turn = 240.0_f32.to_radians() * dt;
        let heading = wrap(previous + wrap(aim - previous).clamp(-turn, turn));
        self.heading = Some(heading);
        let yielding = !direct_clear
            && peers.iter().any(|peer| {
                let other_speed = peer.velocity.length();
                peer.id < id
                    && other_speed > radius * 0.1
                    && intent.dot(peer.velocity).abs() < other_speed * 0.65
                    && !separated(
                        peer.center - at,
                        peer.velocity - intent * speed,
                        radius + peer.radius,
                        0.60,
                    )
            });
        let mut target = 0.0;
        if !yielding {
            let heading = Vec2::from_angle(heading);
            if segment_safe(heading * distance) && predicted(heading.to_angle(), 0.32, 1.0) {
                target = 1.0;
            } else if predicted(heading.to_angle(), 0.32, 0.0) {
                let mut ceiling = 1.0;
                for _ in 0..6 {
                    let middle = (target + ceiling) * 0.5;
                    if segment_safe(heading * (distance * middle))
                        && predicted(heading.to_angle(), 0.32, middle)
                    {
                        target = middle;
                    } else {
                        ceiling = middle;
                    }
                }
            }
        }
        self.scale += (target - self.scale).clamp(-4.0 * dt, 3.0 * dt);
        let step = Vec2::from_angle(heading) * (distance * self.scale);
        if segment_safe(step) { step } else { Vec2::ZERO }
    }
}

fn separated(delta: Vec2, relative: Vec2, radius: f32, horizon: f32) -> bool {
    let approaching = delta.dot(relative);
    if delta.length_squared() < radius * radius && approaching >= 0.0 {
        return true;
    }
    let at = (-approaching / relative.length_squared().max(1.0e-10)).clamp(0.0, horizon);
    (delta + relative * at).length_squared() >= radius * radius
}

fn tangents(delta: Vec2, velocity: Vec2, radius: f32, speed: f32) -> impl Iterator<Item = f32> {
    let distance = delta.length();
    let center = delta.to_angle();
    [1.0, -1.0].into_iter().filter_map(move |side| {
        if distance < radius {
            return Some(center + side * 1.72);
        }
        let ray = Vec2::from_angle(center + side * (radius / distance).asin());
        let along = velocity.dot(ray);
        let discriminant = along * along + speed * speed - velocity.length_squared();
        if discriminant < 0.0 {
            return None;
        }
        let length = discriminant.sqrt() - along;
        (length > 0.0).then(|| (velocity + ray * length).to_angle())
    })
}

fn wrap(angle: f32) -> f32 {
    (angle + PI).rem_euclid(TAU) - PI
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_peer_and_jump_landing_are_predicted_without_blocking_escape() {
        assert!(!separated(
            Vec2::new(24.0, 12.0),
            Vec2::new(-80.0, -40.0),
            10.0,
            0.6
        ));
        assert!(separated(
            Vec2::new(2.0, 0.0),
            Vec2::new(60.0, 0.0),
            10.0,
            0.6
        ));
        let mut steering = Steering::default();
        let obstacle = Obstacle {
            id: 2,
            center: Vec2::new(100.0, 140.0),
            radius: 14.0,
            velocity: Vec2::ZERO,
            landing: Some(Vec2::new(100.0, 0.0)),
        };
        let mut at = Vec2::ZERO;
        let mut side = None;
        for _ in 0..130 {
            let step = steering.step(
                WalkStep {
                    id: 1,
                    at,
                    radius: 14.0,
                    intent: Vec2::X,
                    distance: 1.8,
                    dt: 0.008,
                    peers: &[obstacle],
                },
                |_| true,
            );
            at += step;
            assert!(at.distance(obstacle.landing.unwrap()) >= 28.0);
            if let Some((_, offset)) = steering.lane {
                assert_eq!(*side.get_or_insert(offset.signum()), offset.signum());
            }
        }
        assert!(at.x > 102.0 && at.y.abs() >= 14.0, "{at:?}");
    }
}
