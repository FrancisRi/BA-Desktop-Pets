use glam::{Quat, Vec3, Vec4};
use gltf::animation::{Interpolation, util::ReadOutputs};
use gltf::buffer;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct NodePose {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
    pub morphs: Vec<f32>,
    pub binary_morph_keys: Option<Arc<[bool]>>,
}

pub(crate) struct Clip {
    pub name: String,
    pub duration: f32,
    pub extras: serde_json::Value,
    channels: Vec<Channel>,
}

#[derive(PartialEq)]
struct Channel {
    node: usize,
    interpolation: Interpolation,
    times: Vec<f32>,
    values: Values,
}

#[derive(PartialEq)]
enum Values {
    Translation(Vec<Vec3>),
    Rotation(Vec<Vec4>),
    Scale(Vec<Vec3>),
    Morphs {
        weights: Vec<f32>,
        count: usize,
        binary_keys: Option<Arc<[bool]>>,
    },
}

impl Clip {
    pub fn load(animation: gltf::Animation<'_>, buffers: &[buffer::Data]) -> Result<Self, String> {
        let name = animation.name().map_or_else(
            || format!("Animation {}", animation.index() + 1),
            str::to_owned,
        );
        let mut clip = Self {
            name,
            duration: 0.0,
            extras: animation
                .extras()
                .as_ref()
                .and_then(|data| serde_json::from_str(data.get()).ok())
                .unwrap_or_default(),
            channels: Vec::new(),
        };
        for channel in animation.channels() {
            let reader = channel.reader(|buffer| Some(&buffers[buffer.index()].0));
            let times: Vec<f32> = reader
                .read_inputs()
                .ok_or("Animation is missing key times.")?
                .collect();
            if times.is_empty()
                || times.iter().any(|t| !t.is_finite() || *t < 0.0)
                || times.windows(2).any(|pair| pair[1] < pair[0])
            {
                return Err(format!("Invalid key times in {}.", clip.name));
            }
            let interpolation = channel.sampler().interpolation();
            let samples = times.len()
                * if interpolation == Interpolation::CubicSpline {
                    3
                } else {
                    1
                };
            let mut values = match reader
                .read_outputs()
                .ok_or("Animation is missing key values.")?
            {
                ReadOutputs::Translations(iter) => {
                    Values::Translation(iter.map(Vec3::from).collect())
                }
                ReadOutputs::Rotations(iter) => {
                    Values::Rotation(iter.into_f32().map(Vec4::from).collect())
                }
                ReadOutputs::Scales(iter) => Values::Scale(iter.map(Vec3::from).collect()),
                ReadOutputs::MorphTargetWeights(iter) => {
                    let weights: Vec<_> = iter.into_f32().collect();
                    let count = weights.len() / samples;
                    if count == 0 || count * samples != weights.len() {
                        return Err(format!("Invalid morph key size in {}.", clip.name));
                    }
                    Values::Morphs {
                        weights,
                        count,
                        binary_keys: None,
                    }
                }
            };
            let target = channel.target().node();
            if !matches!(values, Values::Morphs { .. })
                && matches!(target.transform(), gltf::scene::Transform::Matrix { .. })
            {
                return Err(format!(
                    "Animation {} targets a matrix node with TRS keys.",
                    clip.name
                ));
            }
            let valid = match &values {
                Values::Translation(v) | Values::Scale(v) => {
                    v.len() == samples && v.iter().all(|v| v.is_finite())
                }
                Values::Rotation(v) => v.len() == samples && v.iter().all(|v| v.is_finite()),
                Values::Morphs { weights, .. } => weights.iter().all(|v| v.is_finite()),
            };
            if !valid {
                return Err(format!("Invalid key values in {}.", clip.name));
            }
            clip.duration = clip.duration.max(times[times.len() - 1]);
            let times = collapse_keys(times, &mut values, samples);
            if let Values::Morphs {
                weights,
                count,
                binary_keys,
            } = &mut values
            {
                *binary_keys = Some(
                    (0..*count)
                        .map(|index| {
                            interpolation == Interpolation::Step
                                && weights[index..]
                                    .iter()
                                    .step_by(*count)
                                    .all(|&weight| matches!(weight, 0.0 | 1.0))
                        })
                        .collect::<Arc<[_]>>(),
                );
            }
            clip.channels.push(Channel {
                node: target.index(),
                interpolation,
                times,
                values,
            });
        }
        Ok(clip)
    }

    pub fn same_motion(&self, other: &Self) -> bool {
        self.duration == other.duration
            && !self.channels.is_empty()
            && self.channels == other.channels
    }

    pub fn uses(&self, transform_nodes: &[bool], morph_nodes: &[bool], morph_count: usize) -> bool {
        self.channels.iter().any(|channel| match channel.values {
            Values::Morphs { count, .. } => count == morph_count && morph_nodes[channel.node],
            _ => transform_nodes[channel.node],
        })
    }

    pub fn preserve_pickup_morph(&mut self, node: usize) {
        self.channels.retain(|channel| {
            channel.node != node
                || channel.interpolation != Interpolation::Step
                || !matches!(
                    &channel.values,
                    Values::Morphs { count: 1, weights, .. }
                        if weights.iter().all(|&weight| weight == 0.0 || weight == 1.0)
                )
        });
    }

    pub fn sample(&self, nodes: &mut [NodePose], time: f32, hierarchy: &[(usize, Option<usize>)]) {
        for channel in &self.channels {
            let target = &mut nodes[channel.node];
            let span = channel.span(time);
            match &channel.values {
                Values::Translation(v) => target.translation = span.sample(|i| v[i]),
                Values::Scale(v) => target.scale = span.sample(|i| v[i]),
                Values::Rotation(v) => {
                    target.rotation = if channel.interpolation == Interpolation::Linear {
                        rotation(v[span.first]).slerp(rotation(v[span.next]), span.fraction)
                    } else {
                        rotation(span.sample(|i| v[i]))
                    };
                }
                Values::Morphs {
                    weights,
                    count,
                    binary_keys,
                } => {
                    let sampled: Vec<_> = (0..*count)
                        .map(|index| span.sample(|i| weights[i * count + index]))
                        .collect();
                    target.morphs.clone_from(&sampled);
                    target.binary_morph_keys.clone_from(binary_keys);
                    let mut descendants = vec![false; nodes.len()];
                    descendants[channel.node] = true;
                    for &(node, parent) in hierarchy {
                        if parent.is_some_and(|parent| descendants[parent]) {
                            descendants[node] = true;
                            if nodes[node].morphs.len() == *count {
                                nodes[node].morphs.clone_from(&sampled);
                                nodes[node].binary_morph_keys.clone_from(binary_keys);
                            }
                        }
                    }
                }
            }
        }
    }
}

fn collapse_keys(times: Vec<f32>, values: &mut Values, sample_count: usize) -> Vec<f32> {
    if !times.windows(2).any(|pair| pair[0] == pair[1]) {
        return times;
    }
    let retained: Vec<_> = (0..times.len())
        .filter(|&index| times.get(index + 1) != Some(&times[index]))
        .collect();
    let stride = sample_count / times.len();
    fn retain<T: Copy>(values: &mut Vec<T>, retained: &[usize], stride: usize) {
        for (slot, &key) in retained.iter().enumerate() {
            values.copy_within(key * stride..(key + 1) * stride, slot * stride);
        }
        values.truncate(retained.len() * stride);
    }
    match values {
        Values::Translation(values) | Values::Scale(values) => retain(values, &retained, stride),
        Values::Rotation(values) => retain(values, &retained, stride),
        Values::Morphs { weights, count, .. } => retain(weights, &retained, stride * *count),
    }
    retained.iter().map(|&key| times[key]).collect()
}

fn rotation(v: Vec4) -> Quat {
    if v.length_squared() > f32::EPSILON {
        Quat::from_array(v.normalize().to_array())
    } else {
        Quat::IDENTITY
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_cubic_keys_keep_the_later_value_and_both_tangents() {
        let mut values = Values::Translation((0..12).map(|i| Vec3::splat(i as f32)).collect());
        let times = collapse_keys(vec![0.0, 0.5, 0.5, 1.0], &mut values, 12);
        let Values::Translation(values) = values else {
            unreachable!()
        };
        assert_eq!(times, [0.0, 0.5, 1.0]);
        assert_eq!(
            values,
            [0, 1, 2, 6, 7, 8, 9, 10, 11].map(|i| Vec3::splat(i as f32))
        );
    }
}

struct Span {
    first: usize,
    next: usize,
    fraction: f32,
    duration: f32,
    cubic: bool,
}

impl Channel {
    fn span(&self, time: f32) -> Span {
        let after = self.times.partition_point(|t| *t <= time);
        let first = after.saturating_sub(1);
        let next = after.min(self.times.len() - 1);
        let duration = self.times[next] - self.times[first];
        let fraction = if duration > 0.0 && self.interpolation != Interpolation::Step {
            (time - self.times[first]) / duration
        } else {
            0.0
        };
        Span {
            first,
            next,
            duration,
            fraction,
            cubic: self.interpolation == Interpolation::CubicSpline,
        }
    }
}

impl Span {
    fn sample<T>(&self, value: impl Fn(usize) -> T) -> T
    where
        T: std::ops::Add<Output = T> + std::ops::Mul<f32, Output = T>,
    {
        let t = self.fraction;
        if self.cubic {
            let p = self.first * 3 + 1;
            let q = self.next * 3 + 1;
            let t2 = t * t;
            let t3 = t2 * t;
            value(p) * (2.0 * t3 - 3.0 * t2 + 1.0)
                + value(p + 1) * ((t3 - 2.0 * t2 + t) * self.duration)
                + value(q) * (-2.0 * t3 + 3.0 * t2)
                + value(q - 1) * ((t3 - t2) * self.duration)
        } else {
            value(self.first) * (1.0 - t) + value(self.next) * t
        }
    }
}
