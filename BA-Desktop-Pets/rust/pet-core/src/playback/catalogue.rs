use crate::Model;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Family {
    Character,
    Tank,
    Riding,
    Summon,
    BattleSummon,
}

struct Clip {
    stem: String,
    family: Family,
    number: Option<u8>,
    variant: bool,
    index: usize,
}

fn compact(name: &str) -> String {
    name.chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn has(name: &str, words: &[&str]) -> bool {
    words.iter().any(|word| name.contains(word))
}

impl Clip {
    fn read(index: usize, name: &str) -> Option<Self> {
        let mut stem = compact(name)
            .replace("ilde", "idle")
            .replace("callsigh", "callsign")
            .replace("strat", "start")
            .replace("destory", "destroy");
        if has(&stem, &["cutin", "dying", "rootmotion", "summoned"])
            || stem.ends_with("root")
            || stem.starts_with("fx")
        {
            return None;
        }
        let mut family = Family::Character;
        for (prefix, candidate, allowed) in [
            (
                "tank",
                Family::Tank,
                &["normal", "idle", "move", "reload", "vital", "appearance"][..],
            ),
            (
                "riding",
                Family::Riding,
                &[
                    "attack", "idle", "ing", "end", "reload", "retreat", "destroy", "ex",
                ],
            ),
            (
                "bst",
                Family::BattleSummon,
                &["attack", "idle", "move", "death", "formation"],
            ),
            (
                "st",
                Family::Summon,
                &["attack", "idle", "move", "death", "formation"],
            ),
        ] {
            if let Some(rest) = stem
                .strip_prefix(prefix)
                .filter(|rest| allowed.iter().any(|part| rest.starts_with(part)))
            {
                family = candidate;
                stem = match candidate {
                    Family::Riding if rest.starts_with("ing") || rest.starts_with("endnormal") => {
                        format!("move{rest}")
                    }
                    Family::Riding if rest.starts_with("ex") => format!(
                        "exs{}",
                        rest.trim_start_matches("ex").trim_start_matches('s')
                    ),
                    _ if rest.starts_with("attack")
                        || rest.starts_with("idle")
                        || rest.starts_with("reload") =>
                    {
                        format!("normal{rest}")
                    }
                    _ if rest.starts_with("death") || rest.starts_with("destroy") => {
                        "vitaldeath".to_owned()
                    }
                    _ if rest.starts_with("retreat") => "vitalretreat".to_owned(),
                    _ => rest.replace("vitaldestroy", "vitaldeath"),
                };
                break;
            }
        }
        let mut number = None;
        let mut variant = false;
        let mut unnumbered = String::with_capacity(stem.len());
        let mut rest = stem.as_str();
        while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
            unnumbered.push_str(&rest[..at]);
            let digits = rest[at..].bytes().take_while(u8::is_ascii_digit).count();
            let after = &rest[at + digits..];
            if digits <= 2 && numbered_role(&unnumbered, after) {
                if number.is_some() {
                    variant = true;
                } else {
                    number = rest[at..at + digits].parse().ok();
                }
            } else {
                unnumbered.push_str(&rest[at..at + digits]);
            }
            rest = after;
        }
        unnumbered.push_str(rest);
        Some(Self {
            stem: unnumbered,
            family,
            number,
            variant,
            index,
        })
    }

    fn score(&self, role: &str) -> Option<i32> {
        let name = &self.stem;
        let wanted = compact(role);
        let cafe = has(name, &["cafe", "cafeteria", "coffee", "咖啡"]);
        let attack = has(name, &["attack", "shoot", "fire", "攻击"]);
        let movement = has(name, &["move", "walk", "run", "行走", "移动"]);
        let start = has(name, &["start", "begin", "enter", "准备"]);
        let end = has(name, &["end", "stop", "exit", "结束"]);
        let delay = has(name, &["delay", "idle", "ready", "wait", "等待"]);
        let reload = has(name, &["reload", "换弹"]);
        let idle = has(name, &["idle", "rest", "空闲"])
            && !attack
            && !movement
            && !has(
                name,
                &["exs", "skill", "interaction", "subidle", "idlestart"],
            );
        let posture = if has(
            name,
            &["normal", "default", "basic", "battle", "combat", "普通"],
        ) {
            Some("Normal")
        } else if has(name, &["stand", "站立"]) {
            Some("Stand")
        } else if has(name, &["kneel", "crouch", "squat", "蹲", "跪"]) {
            Some("Kneel")
        } else {
            None
        };
        let wanted_pose = ["Normal", "Stand", "Kneel"]
            .into_iter()
            .find(|pose| role.contains(pose));
        let matched = if let Some(pose) = wanted_pose {
            if cafe || posture.unwrap_or("Normal") != pose {
                return None;
            }
            if role.contains("_Attack_") {
                attack
                    && !(start && end)
                    && match role.rsplit('_').next()? {
                        "Start" => start,
                        "End" => end,
                        "Delay" => delay,
                        "Reload" => reload,
                        _ => !start && !end && !delay && !reload,
                    }
            } else if role.ends_with("_Reload") {
                reload
            } else if role.ends_with("_Callsign") {
                has(name, &["callsign", "command", "指挥"])
            } else if role.starts_with("Move_End") {
                movement && end
            } else {
                idle
            }
        } else {
            match role {
                "Cafe_Idle" => idle && posture.is_none(),
                "Cafe_Walk" | "Move_Ing" => {
                    movement
                        && !attack
                        && (role == "Cafe_Walk" || !cafe)
                        && !has(
                            name,
                            &[
                                "end",
                                "stop",
                                "start",
                                "jump",
                                "callsign",
                                "public",
                                "interaction",
                                "结束",
                                "跳",
                            ],
                        )
                }
                "Cafe_Reaction" => has(name, &["reaction", "click", "touch", "反应"]),
                "Formation_Idle" => name == "formationidle",
                "Formation_Pickup" => has(name, &["pickup", "pick", "grab", "拖拽"]),
                "Move_Jump" => has(name, &["jump", "hop", "跳"]) && !name.contains("random"),
                "Exs" => ["exs", "skill", "技能"]
                    .iter()
                    .any(|word| name.ends_with(word)),
                "Vital_Death" => ["death", "die", "dead", "死亡"]
                    .iter()
                    .any(|word| name.ends_with(word)),
                "Vital_Retreat" => has(name, &["retreat", "withdraw", "退场"]),
                "Victory_Start" => has(name, &["victory", "win", "胜利"]) && start,
                "Victory_End" => has(name, &["victory", "win", "胜利"]) && end,
                _ => false,
            }
        };
        matched.then(|| {
            let rank = if name == &wanted {
                1000
            } else if name.ends_with(&wanted) {
                800
            } else {
                300 + 100 * i32::from(wanted_pose.is_some() && wanted_pose == posture)
                    + 100 * i32::from(role.starts_with("Cafe") && cafe)
            };
            rank + 20 * i32::from(name == "formationidle")
                - 40 * i32::from(name.contains("random"))
                - 20 * i32::from(self.variant)
        })
    }
}

fn numbered_role(before: &str, after: &str) -> bool {
    if before.is_empty() {
        return [
            "normal",
            "stand",
            "kneel",
            "cafe",
            "move",
            "formation",
            "vital",
            "victory",
            "exs",
        ]
        .iter()
        .any(|role| after.starts_with(role));
    }
    if [
        "normal", "stand", "kneel", "attack", "shoot", "fire", "move", "exs",
    ]
    .iter()
    .any(|role| before.ends_with(role))
        && (after.is_empty()
            || [
                "idle", "attack", "ready", "reload", "public", "callsign", "move", "vital",
                "victory", "end", "start", "delay", "ing", "loop", "jump",
            ]
            .iter()
            .any(|role| after.starts_with(role)))
    {
        return true;
    }
    (after.is_empty() || after == "random")
        && [
            "idle",
            "reload",
            "callsign",
            "moveing",
            "movejump",
            "moveendnormal",
            "moveendstand",
            "moveendkneel",
            "attackstart",
            "attackend",
            "attackdelay",
            "attacking",
            "victorystart",
            "victoryend",
            "vitaldeath",
            "vitalretreat",
        ]
        .iter()
        .any(|role| before.ends_with(role))
}

type Group = (Family, Option<u8>);

pub(super) struct Catalogue {
    pub roles: BTreeMap<String, usize>,
    pub formation: Vec<(usize, Option<usize>)>,
}

pub(super) fn discover(model: &Model) -> Catalogue {
    let clips: Vec<_> = model
        .clips()
        .enumerate()
        .filter(|(_, (_, duration))| *duration > 0.0)
        .filter_map(|(index, (name, _))| Clip::read(index, name))
        .collect();
    let resolve = |role: &str, (family, group): Group| {
        let mut choices: Vec<_> = clips
            .iter()
            .filter(|clip| clip.family == family)
            .filter_map(|clip| clip.score(role).map(|score| (clip, score)))
            .collect();
        let numbered = choices.iter().any(|(clip, _)| clip.number.is_some());
        let fallback = (role == "Exs" && group.is_none())
            .then(|| choices.iter().filter_map(|(clip, _)| clip.number).min())
            .flatten();
        choices.retain(|(clip, _)| {
            clip.number == group || (clip.number.is_none() && (group == Some(1) || !numbered))
        });
        if choices.is_empty()
            && let Some(number) = fallback
        {
            choices.extend(
                clips
                    .iter()
                    .filter(|clip| clip.family == family && clip.number == Some(number))
                    .filter_map(|clip| clip.score(role).map(|score| (clip, score))),
            );
        }
        choices.sort_by_key(|(clip, score)| (-*score, clip.index));
        let &(first, score) = choices.first()?;
        choices
            .iter()
            .skip(1)
            .take_while(|(_, other)| *other == score)
            .all(|(clip, _)| model.same_motion(first.index, clip.index))
            .then_some(first.index)
    };
    let mut groups: Vec<Group> = [
        Family::Character,
        Family::Tank,
        Family::Riding,
        Family::Summon,
        Family::BattleSummon,
    ]
    .into_iter()
    .map(|family| (family, None))
    .collect();
    groups.extend(
        clips
            .iter()
            .filter(|clip| {
                clip.number.is_some() && has(&clip.stem, &["normal", "stand", "kneel", "move"])
            })
            .map(|clip| (clip.family, clip.number)),
    );
    groups.sort_unstable();
    groups.dedup();
    let poses = ["Normal", "Stand", "Kneel"];
    let selected = groups
        .into_iter()
        .find(|&(family, number)| {
            let group = (family, number);
            let idle_clips = poses
                .iter()
                .filter_map(|pose| {
                    let idle = resolve(&format!("{pose}_Idle"), group)?;
                    resolve(&format!("{pose}_Attack_Ing"), group).map(|_| idle)
                })
                .collect::<Vec<_>>();
            if idle_clips.is_empty() || number.is_some() {
                return !idle_clips.is_empty();
            }
            let numbered_idle = clips.iter().filter(|clip| {
                clip.family == family && clip.number.is_some() && clip.stem.contains("idle")
            });
            let posture = |clip: &Clip| has(&clip.stem, &["normal", "stand", "kneel"]);
            !numbered_idle.clone().any(posture)
                && (numbered_idle.count() == 0
                    || clips
                        .iter()
                        .any(|clip| idle_clips.contains(&clip.index) && posture(clip)))
        })
        .unwrap_or((Family::Character, None));
    let everyday = (Family::Character, selected.1);
    let mut roles = BTreeMap::new();
    for role in ["Cafe_Idle", "Cafe_Walk", "Cafe_Reaction"] {
        if let Some(clip) = resolve(role, everyday) {
            roles.insert(role.to_owned(), clip);
        }
    }
    if let Some(clip) = resolve("Formation_Pickup", everyday) {
        roles.insert("Cafe_Pickup".to_owned(), clip);
    }
    for role in [
        "Move_Ing",
        "Move_Jump",
        "Formation_Pickup",
        "Exs",
        "Vital_Death",
        "Vital_Retreat",
        "Victory_Start",
        "Victory_End",
    ] {
        if let Some(clip) = resolve(role, selected) {
            roles.insert(role.to_owned(), clip);
        }
    }
    if let Some(clip) = roles
        .get("Exs")
        .copied()
        .or_else(|| resolve("Exs", everyday))
    {
        roles.insert("Manual_Exs".to_owned(), clip);
    }
    for pose in poses {
        for suffix in [
            "Idle",
            "Attack_Start",
            "Attack_Delay",
            "Attack_Ing",
            "Attack_End",
            "Reload",
            "Callsign",
        ] {
            let role = format!("{pose}_{suffix}");
            let clip = if suffix == "Reload" {
                resolve(&format!("{pose}_Attack_Reload"), selected)
                    .or_else(|| resolve(&role, selected))
            } else {
                resolve(&role, selected)
            };
            if let Some(clip) = clip {
                roles.insert(role, clip);
            }
        }
        let role = format!("Move_End_{pose}");
        if let Some(clip) = resolve(&role, selected) {
            roles.insert(role, clip);
        }
    }
    if !roles.contains_key("Cafe_Idle") {
        let fallback = poses
            .iter()
            .find_map(|pose| {
                roles.get(&format!("{pose}_Attack_Ing"))?;
                roles.get(&format!("{pose}_Idle")).copied()
            })
            .or_else(|| (!clips.is_empty()).then_some(0));
        if let Some(clip) = fallback {
            roles.insert("Cafe_Idle".to_owned(), clip);
        }
    }
    for (role, fallback) in [("Cafe_Walk", "Move_Ing"), ("Cafe_Pickup", "Cafe_Idle")] {
        if let Some(clip) = roles.get(fallback).copied() {
            roles.entry(role.to_owned()).or_insert(clip);
        }
    }
    let formation = clips
        .iter()
        .filter(|clip| matches!(clip.stem.as_str(), "formationidle" | "formationidlerandom"))
        .map(|clip| {
            (
                clip.index,
                resolve("Formation_Pickup", (clip.family, clip.number))
                    .or_else(|| resolve("Formation_Pickup", (Family::Character, clip.number))),
            )
        })
        .collect();
    Catalogue { roles, formation }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::{fs, path::Path};

    #[test]
    fn imported_animation_roles_match_the_native_release() {
        let Some(root) = std::env::var_os("BA_DESKTOP_PETS_LEGACY_ANIMATION_DIR") else {
            return;
        };
        let roles = [
            ("cafe", "idle", "Cafe_Idle"),
            ("cafe", "walk", "Cafe_Walk"),
            ("cafe", "reaction", "Cafe_Reaction"),
            ("cafe", "pickup", "Cafe_Pickup"),
            ("manual", "skill", "Manual_Exs"),
            ("battle", "move", "Move_Ing"),
            ("battle", "jump", "Move_Jump"),
            ("battle", "pickup", "Formation_Pickup"),
            ("battle", "skill", "Exs"),
            ("battle", "death", "Vital_Death"),
            ("battle", "retreat", "Vital_Retreat"),
            ("battle", "victoryStart", "Victory_Start"),
            ("battle", "victoryEnd", "Victory_End"),
        ];
        let index = |value: &Value| value.as_u64().map(|index| index as usize);
        let mut mismatches = Vec::new();
        let mut compared = 0;
        for entry in fs::read_dir(root).unwrap().flatten() {
            let folder = entry.path().join("behavior");
            let Ok(files) = fs::read_dir(folder) else {
                continue;
            };
            for report in files.flatten().filter(|f| {
                f.file_name()
                    .to_string_lossy()
                    .ends_with(".animations.json")
            }) {
                let native: Value =
                    serde_json::from_slice(&fs::read(report.path()).unwrap()).unwrap();
                let source = Path::new(native["source"].as_str().unwrap());
                let model = Model::load(&fs::read(source).unwrap()).unwrap();
                let current = discover(&model);
                let legacy = &native["catalog"];
                let mut check = |role: &str, actual: Option<usize>, expected: Option<usize>| {
                    if expected != actual {
                        let name = |i| model.clips().nth(i).unwrap().0;
                        mismatches.push(format!(
                            "{} {role}: Rust {:?}, native {:?}",
                            source.file_stem().unwrap().to_string_lossy(),
                            actual.map(name),
                            expected.map(name)
                        ));
                    }
                };
                for (section, key, role) in roles {
                    check(
                        role,
                        current.roles.get(role).copied(),
                        index(&legacy[section][key]),
                    );
                }
                for pose in legacy["battle"]["poses"].as_array().unwrap() {
                    let name = pose["name"].as_str().unwrap();
                    for (key, suffix) in [
                        ("idle", "Idle"),
                        ("start", "Attack_Start"),
                        ("delay", "Attack_Delay"),
                        ("attack", "Attack_Ing"),
                        ("end", "Attack_End"),
                        ("reload", "Reload"),
                        ("callsign", "Callsign"),
                        ("moveEnd", "Move_End"),
                    ] {
                        let role = if key == "moveEnd" {
                            format!("{suffix}_{name}")
                        } else {
                            format!("{name}_{suffix}")
                        };
                        let mut clip = current.roles.get(&role).copied();
                        if key == "delay" && clip.is_none() {
                            clip = current.roles.get(&format!("{name}_Idle")).copied();
                        }
                        check(&role, clip, index(&pose[key]));
                    }
                }
                let legacy_formation = legacy["formation"]["poses"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|pose| (index(&pose["idle"]).unwrap(), index(&pose["pickup"])))
                    .collect::<Vec<_>>();
                if legacy_formation != current.formation {
                    mismatches.push(format!("{} formation differs", source.display()));
                }
                compared += 1;
            }
        }
        assert!(compared > 0);
        assert!(
            mismatches.is_empty(),
            "{compared} models\n{}",
            mismatches.join("\n")
        );
    }
}
