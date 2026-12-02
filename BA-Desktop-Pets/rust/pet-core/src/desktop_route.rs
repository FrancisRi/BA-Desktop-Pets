use crate::motion::WorkArea;
use glam::Vec2;

#[derive(Clone, Copy)]
struct Portal {
    axis: usize,
    seam: f32,
    arrival: f32,
    lateral: (f32, f32),
}

impl Portal {
    fn destination(self, start: Vec2, goal: Vec2) -> Vec2 {
        let run = goal[self.axis] - start[self.axis];
        let fraction = if run.abs() > 0.001 {
            ((self.seam - start[self.axis]) / run).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let mut point = start.lerp(goal, fraction);
        let side = 1 - self.axis;
        point[side] = point[side].clamp(self.lateral.0, self.lateral.1);
        point[self.axis] = self.arrival;
        point
    }
}

pub(crate) fn next_waypoint(
    start: Vec2,
    goal: Vec2,
    screens: &[WorkArea],
    radius: f32,
    max_gap: f32,
) -> Option<Vec2> {
    if screens.is_empty()
        || screens
            .iter()
            .any(|&screen| screen.contains(start) && screen.contains(goal))
    {
        return Some(goal);
    }
    let nearest = |point: Vec2| {
        screens
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                point
                    .distance_squared(point.clamp(a.min, a.max))
                    .total_cmp(&point.distance_squared(point.clamp(b.min, b.max)))
            })
            .map(|(index, _)| index)
    };
    let source = nearest(start)?;
    let destination = nearest(goal)?;
    if source == destination {
        return Some(goal);
    }
    let mut costs = vec![f32::INFINITY; screens.len()];
    let mut entered = vec![None; screens.len()];
    let mut visited = vec![false; screens.len()];
    costs[source] = 0.0;
    while let Some((node, cost)) = costs
        .iter()
        .copied()
        .enumerate()
        .filter(|(i, cost)| !visited[*i] && cost.is_finite())
        .min_by(|(_, left), (_, right)| left.total_cmp(right))
    {
        if node == destination {
            return entered[node].map(|portal: Portal| portal.destination(start, goal));
        }
        visited[node] = true;
        for next in 0..screens.len() {
            if visited[next] {
                continue;
            }
            let Some(portal) = connection(screens[node], screens[next], radius, max_gap) else {
                continue;
            };
            let previous = if source == node {
                start
            } else {
                (screens[node].min + screens[node].max) * 0.5
            };
            let entry = portal.destination(previous, goal);
            let edge = previous.distance(entry)
                + if next == destination {
                    entry.distance(goal)
                } else {
                    0.0
                };
            if cost + edge < costs[next] {
                costs[next] = cost + edge;
                entered[next] = entered[node].or(Some(portal));
            }
        }
    }
    None
}

fn connection(from: WorkArea, to: WorkArea, radius: f32, max_gap: f32) -> Option<Portal> {
    (0..2)
        .filter_map(|axis| {
            let side = 1 - axis;
            let overlap = (
                from.min[side].max(to.min[side]) + radius,
                from.max[side].min(to.max[side]) - radius,
            );
            if overlap.0 > overlap.1 {
                return None;
            }
            let forward = (to.min[axis] + to.max[axis]) >= (from.min[axis] + from.max[axis]);
            let (seam, entry, gap) = if forward {
                (
                    from.max[axis],
                    to.min[axis] + radius,
                    (to.min[axis] - from.max[axis]).max(0.0),
                )
            } else {
                (
                    from.min[axis],
                    to.max[axis] - radius,
                    (from.min[axis] - to.max[axis]).max(0.0),
                )
            };
            if gap > max_gap || !(to.min[axis]..=to.max[axis]).contains(&entry) {
                return None;
            }
            let arrival = if forward {
                entry.max(seam + 1.0).min(to.max[axis])
            } else {
                entry.min(seam - 1.0).max(to.min[axis])
            };
            Some((
                gap,
                Portal {
                    axis,
                    seam,
                    arrival,
                    lateral: overlap,
                },
            ))
        })
        .min_by(|(a, _), (b, _)| a.total_cmp(b))
        .map(|(_, portal)| portal)
}

pub(crate) fn clears_peer(from: Vec2, to: Vec2, peer: Vec2, spacing: f32) -> bool {
    let delta = to - from;
    let length = delta.length_squared();
    if length <= f32::EPSILON {
        return true;
    }
    let distance = from.distance_squared(peer);
    let radius = spacing * spacing;
    if distance < radius {
        return (from - peer).dot(delta) >= 0.0;
    }
    let nearest = from + delta * (((peer - from).dot(delta) / length).clamp(0.0, 1.0));
    nearest.distance_squared(peer) >= radius
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_stays_on_displays_in_an_l_shaped_desktop() {
        let screens = [
            WorkArea {
                min: Vec2::ZERO,
                max: Vec2::new(500.0, 400.0),
            },
            WorkArea {
                min: Vec2::new(500.0, 0.0),
                max: Vec2::new(1000.0, 400.0),
            },
            WorkArea {
                min: Vec2::new(500.0, 400.0),
                max: Vec2::new(1000.0, 900.0),
            },
        ];
        let start = Vec2::new(100.0, 300.0);
        let goal = Vec2::new(800.0, 650.0);
        let first = next_waypoint(start, goal, &screens, 30.0, 0.0).unwrap();
        assert!(first.x >= 530.0 && first.y <= 370.0);
        let second = next_waypoint(first, goal, &screens, 30.0, 0.0).unwrap();
        assert!(second.x >= 530.0 && second.y >= 430.0);
        assert_eq!(next_waypoint(second, goal, &screens, 30.0, 0.0), Some(goal));
        assert!(next_waypoint(start, goal, &[screens[0], screens[2]], 30.0, 0.0).is_none());
    }

    #[test]
    fn peer_sweep_detects_tunneling_and_allows_existing_overlap_to_clear() {
        let peer = Vec2::new(50.0, 0.0);
        assert!(!clears_peer(Vec2::ZERO, Vec2::new(100.0, 0.0), peer, 20.0));
        assert!(clears_peer(
            Vec2::new(45.0, 0.0),
            Vec2::new(42.0, 0.0),
            peer,
            20.0
        ));
        assert!(!clears_peer(
            Vec2::new(45.0, 0.0),
            Vec2::new(47.0, 0.0),
            peer,
            20.0
        ));
    }
}
