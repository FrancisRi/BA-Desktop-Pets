use super::{Bounds, Model};
use gltf::json::Extras;
use serde_json::Value;

#[derive(Default)]
pub(super) struct Visibility {
    rest: Vec<bool>,
    clips: Vec<Vec<bool>>,
}

impl Visibility {
    pub(super) fn includes(&self, node: usize, clip: Option<usize>) -> bool {
        clip.and_then(|index| self.clips.get(index))
            .unwrap_or(&self.rest)
            .get(node)
            .copied()
            .unwrap_or(true)
    }
}

struct Tags {
    name: String,
    keys: Vec<String>,
}

impl Tags {
    fn matches(&self, tag: &str) -> bool {
        self.name == tag || self.keys.iter().any(|key| key == tag)
    }
}

pub(super) fn prepare(model: &mut Model, document: &gltf::Document) -> Visibility {
    let tags: Vec<_> = document
        .nodes()
        .map(|node| {
            let mesh = node.mesh();
            let mut keys = mesh
                .as_ref()
                .map_or_else(Vec::new, |mesh| read_tags(mesh.extras()));
            keys.extend(read_tags(node.extras()));
            Tags {
                name: key(node
                    .name()
                    .or_else(|| mesh.as_ref().and_then(|mesh| mesh.name()))
                    .unwrap_or("")),
                keys,
            }
        })
        .collect();
    let mut parents = vec![None; tags.len()];
    let mut optional = vec![false; tags.len()];
    for &(node, parent) in &model.hierarchy {
        parents[node] = parent;
        optional[node] = tags[node].matches("optional") || parent.is_some_and(|p| optional[p]);
    }
    preserve_pickup_faces(model, &tags);

    let mut visibility = Visibility {
        rest: optional.iter().map(|optional| !optional).collect(),
        clips: Vec::with_capacity(model.clips.len()),
    };
    for clip in &model.clips {
        let mut overrides = vec![None; tags.len()];
        for (operation, value) in [("hide", false), ("show", true)] {
            for tag in names(&clip.extras[operation]).into_iter().map(key) {
                let has_name = tags.iter().any(|node| node.name == tag);
                for &(node, _) in &model.hierarchy {
                    let matched = if has_name {
                        tags[node].name == tag
                    } else {
                        tags[node].matches(&tag)
                    };
                    if matched {
                        overrides[node] = Some(value);
                    }
                }
            }
        }
        let mut visible = visibility.rest.clone();
        for &(node, parent) in &model.hierarchy {
            let inherited = parent.and_then(|p| overrides[p]);
            overrides[node] = overrides[node].or(inherited);
            if let Some(include) = overrides[node] {
                visible[node] = include;
            }
        }
        visibility.clips.push(visible);
    }

    let primary = model
        .surfaces
        .iter()
        .filter(|part| !optional[part.node] && part.skin.is_some())
        .max_by_key(|part| part.points.len())
        .and_then(|part| part.skin);
    let mut common = vec![false; tags.len()];
    if let Some(skin) = primary {
        let joints = &model.skins[skin].joints;
        let mut joint_node = vec![false; tags.len()];
        for &(node, _) in joints {
            joint_node[node] = true;
        }
        for &(node, _) in joints {
            if !std::iter::successors(parents[node], |&index| parents[index])
                .any(|index| joint_node[index])
            {
                mark_chain(node, &parents, &mut common);
            }
        }
    }
    let mut driven = vec![vec![false; model.clips.len()]; tags.len()];
    for part in model.surfaces.iter().filter(|part| optional[part.node]) {
        let mut morphs = vec![false; tags.len()];
        mark_chain(part.node, &parents, &mut morphs);
        let mut transforms = morphs.clone();
        if let Some(skin) = part.skin {
            for vertex in &part.points {
                if let Some((indices, weights)) = vertex.skinning {
                    for (joint, _) in indices
                        .into_iter()
                        .zip(weights)
                        .filter(|&(_, weight)| weight > 0.0)
                    {
                        let node = model.skins[skin].joints[joint as usize].0;
                        if !transforms[node] {
                            mark_chain(node, &parents, &mut transforms);
                        }
                    }
                }
            }
        }
        if part.skin != primary {
            for (used, &root) in transforms.iter_mut().zip(&common) {
                *used &= !root;
            }
        }
        for (index, clip) in model.clips.iter().enumerate() {
            driven[part.node][index] |= clip.uses(&transforms, &morphs, part.morphs.len());
        }
    }
    for part in model.surfaces.iter().filter(|part| optional[part.node]) {
        for (visible, &animated) in visibility.clips.iter_mut().zip(&driven[part.node]) {
            visible[part.node] &= animated;
        }
    }
    visibility
}

fn preserve_pickup_faces(model: &mut Model, tags: &[Tags]) {
    let mut faces = model
        .surfaces
        .iter()
        .filter(|part| tags[part.node].name.contains("face"))
        .map(|part| part.node);
    let Some(face) = faces.next() else { return };
    if faces.any(|other| other != face)
        || model.nodes[face].morphs != [0.0]
        || !tags[face].keys.iter().any(|tag| tag.starts_with("switch"))
    {
        return;
    }
    let collapse = model
        .surfaces
        .iter()
        .filter(|part| part.node == face)
        .all(|part| {
            let [morph] = part.morphs.as_slice() else {
                return false;
            };
            let mut base = Bounds::empty();
            let mut reduced = Bounds::empty();
            for (point, delta) in part.points.iter().zip(morph) {
                base.min = base.min.min(point.position);
                base.max = base.max.max(point.position);
                let collapsed = point.position + delta;
                reduced.min = reduced.min.min(collapsed);
                reduced.max = reduced.max.max(collapsed);
            }
            let size = (base.max - base.min).length();
            size >= 1e-6 && (reduced.max - reduced.min).length() <= size * 1e-5
        });
    if collapse {
        for clip in &mut model.clips {
            let name = key(&clip.name);
            if name.contains("pickup") || name.contains("grab") || name.contains("拖拽") {
                clip.preserve_pickup_morph(face);
            }
        }
    }
}

fn mark_chain(node: usize, parents: &[Option<usize>], flags: &mut [bool]) {
    for parent in std::iter::successors(Some(node), |&index| parents[index]) {
        flags[parent] = true;
    }
}

fn key(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '[' | ']' | '.' | ':' | '/'))
        .map(|c| {
            if c.is_whitespace() {
                '_'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect()
}

fn read_tags(extras: &Extras) -> Vec<String> {
    extras
        .as_ref()
        .and_then(|extras| {
            serde_json::from_str::<serde_json::Map<String, Value>>(extras.get()).ok()
        })
        .into_iter()
        .flatten()
        .filter(|(_, value)| {
            !value.is_null() && value.as_bool() != Some(false) && value.as_f64() != Some(0.0)
        })
        .map(|(name, _)| key(&name))
        .collect()
}

fn names(value: &Value) -> Vec<&str> {
    if let Some(values) = value.as_array() {
        values.iter().filter_map(Value::as_str).collect()
    } else if let Some(text) = value.as_str() {
        text.split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect()
    } else {
        Vec::new()
    }
}
