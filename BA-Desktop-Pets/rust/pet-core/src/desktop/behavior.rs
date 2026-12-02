use ba_desktop_pets_core::{Motion, Playback};
use std::{
    error::Error,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
mod xml;
use xml::Element;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct Behavior {
    file: PathBuf,
    observed: Option<Vec<u8>>,
    checked: Option<Instant>,
}

#[derive(Default)]
struct Rules {
    idle: Option<String>,
    pickup: Option<String>,
    walk: Option<String>,
    returning: Option<String>,
    reactions: Vec<String>,
    tracking: bool,
}

#[derive(Clone, Copy, Default)]
struct Conditions {
    click: bool,
    drag: bool,
}

impl Behavior {
    pub fn new(data: &Path, model: &Path, playback: &Playback) -> io::Result<Self> {
        let directory = data.join("behavior");
        fs::create_dir_all(&directory)?;
        let mut name = model.file_stem().unwrap_or_default().to_owned();
        name.push(".bt.xml");
        let file = directory.join(name);
        if !file.is_file()
            && let Some(template) = template(playback)
        {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&file)
            {
                Ok(mut file) => {
                    use std::io::Write;
                    file.write_all(template.as_bytes())?;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Ok(Self {
            file,
            observed: None,
            checked: None,
        })
    }

    pub fn poll(&mut self, playback: &mut Playback, motion: &mut Motion) {
        let now = Instant::now();
        if self
            .checked
            .is_some_and(|checked| now - checked < Duration::from_millis(500))
        {
            return;
        }
        self.checked = Some(now);
        let Ok(data) = fs::read(&self.file) else {
            return;
        };
        if self.observed.as_ref() == Some(&data) {
            return;
        }
        let mut report: OsString = self.file.as_os_str().to_owned();
        report.push(".error.txt");
        match parse(&data, playback) {
            Ok(rules) => {
                let idle = rules
                    .idle
                    .as_deref()
                    .or_else(|| playback.cafe_clip("Cafe_Idle"))
                    .map(str::to_owned);
                if let Some(idle) = idle {
                    playback.set_cafe_clips(
                        &idle,
                        rules.walk.as_deref().or(rules.returning.as_deref()),
                        rules.pickup.as_deref(),
                        &rules.reactions,
                    );
                }
                motion.cafe_behavior(
                    rules.walk.is_some(),
                    rules.returning.is_some(),
                    rules.tracking,
                );
                let _ = fs::remove_file(report);
            }
            Err(error) => {
                let _ = fs::write(report, error.to_string());
            }
        }
        self.observed = Some(data);
    }
}

fn parse(data: &[u8], playback: &Playback) -> Result<Rules> {
    let xml = if let Some(utf16) = data.strip_prefix(&[0xff, 0xfe]) {
        let units: Vec<_> = utf16
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        String::from_utf16(&units)?
    } else {
        std::str::from_utf8(data)?
            .trim_start_matches('\u{feff}')
            .to_owned()
    };
    let root = xml::parse(&xml)?;
    let main_id = root.attribute("main_tree_to_execute");
    let mut rules = Rules::default();
    for tree in root
        .children
        .iter()
        .filter(|element| element.name == "BehaviorTree")
    {
        if main_id.is_empty() || tree.attribute("ID") == main_id {
            read_tree(tree, Conditions::default(), playback, &mut rules, 0)?;
            return Ok(rules);
        }
    }
    Err("行为配置中没有找到主树".into())
}

fn read_tree(
    element: &Element<'_>,
    mut conditions: Conditions,
    playback: &Playback,
    rules: &mut Rules,
    depth: u32,
) -> Result<()> {
    if depth > 64 {
        return Err("咖啡厅行为树层级过深".into());
    }
    let tag = element.name;
    let read_clip = || -> Result<String> {
        let name = element.attribute("clip");
        let name = if name.is_empty() && matches!(tag, "WalkRandom" | "ReturnHome") {
            playback
                .cafe_clip("Cafe_Walk")
                .unwrap_or_default()
                .to_owned()
        } else {
            name.to_owned()
        };
        if playback.has_clip(&name) {
            Ok(name)
        } else {
            Err(format!("行为配置引用了未找到的动作 {name}").into())
        }
    };
    match tag {
        "LoopAnimation" | "PlayAnimation" => {
            let name = read_clip()?;
            if conditions.drag {
                rules.pickup.get_or_insert(name);
            } else if conditions.click || element.attribute("consume_click") == "true" {
                rules.reactions.push(name);
            } else {
                rules.idle.get_or_insert(name);
            }
        }
        "PlayRandomAnimation" => {
            let clips = element.attribute("clips");
            let names: Vec<_> = clips.split(';').map(str::trim).map(str::to_owned).collect();
            if names.iter().any(|name| !playback.has_clip(name)) {
                return Err("随机动作列表中含有不存在的片段".into());
            }
            if conditions.click {
                rules.reactions.extend(names);
            } else if conditions.drag {
                rules.pickup = names.into_iter().next();
            } else {
                rules.idle = names.into_iter().next();
            }
        }
        "WalkRandom" => {
            rules.walk.get_or_insert(read_clip()?);
        }
        "ReturnHome" => {
            rules.returning.get_or_insert(read_clip()?);
        }
        "FaceCursor" => rules.tracking = true,
        "BehaviorTree" | "Sequence" | "ReactiveSequence" | "Fallback" | "ReactiveFallback" => {
            let sequence = matches!(tag, "Sequence" | "ReactiveSequence");
            for child in &element.children {
                if sequence {
                    match child.name {
                        "IsDragging" => conditions.drag = true,
                        "HasPendingClick" => conditions.click = true,
                        _ => {}
                    }
                }
                read_tree(child, conditions, playback, rules, depth + 1)?;
            }
        }
        "UserInactive" | "IdleCooldownReady" | "ActiveInputChance" | "IsDragging"
        | "HasPendingClick" => {}
        _ => return Err(format!("此版本无法读取自定义行为节点 {tag}").into()),
    }
    Ok(())
}

fn quoted(name: &str) -> String {
    name.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}

fn template(playback: &Playback) -> Option<String> {
    let idle = quoted(playback.cafe_clip("Cafe_Idle")?);
    let mut tree = String::from(
        "<root BTCPP_format=\"4\" main_tree_to_execute=\"Cafe\">\n  <BehaviorTree ID=\"Cafe\">\n    <ReactiveFallback>\n",
    );
    let role = |name| playback.cafe_clip(name).map(quoted);
    if let Some(pickup) = role("Cafe_Pickup") {
        tree.push_str(&format!("      <ReactiveSequence><IsDragging/><LoopAnimation clip=\"{pickup}\"/></ReactiveSequence>\n"));
    }
    if let Some(reaction) = role("Cafe_Reaction") {
        tree.push_str(&format!("      <Sequence><HasPendingClick/><PlayAnimation clip=\"{reaction}\" consume_click=\"true\"/></Sequence>\n"));
    }
    if let Some(walk) = role("Cafe_Walk") {
        tree.push_str(&format!("      <ReturnHome clip=\"{walk}\"/>\n      <Sequence><ActiveInputChance/><FaceCursor/></Sequence>\n      <ReactiveSequence><UserInactive/><IdleCooldownReady/><WalkRandom clip=\"{walk}\"/></ReactiveSequence>\n"));
    } else {
        tree.push_str("      <Sequence><ActiveInputChance/><FaceCursor/></Sequence>\n");
    }
    tree.push_str(&format!("      <LoopAnimation clip=\"{idle}\"/>\n    </ReactiveFallback>\n  </BehaviorTree>\n</root>\n"));
    Some(tree)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ba_desktop_pets_core::{Event, Mode, Model};

    #[test]
    fn reads_default_and_custom_cafe_xml() -> Result<()> {
        let model = Model::load(include_bytes!("../../../../assets/Reisa.glb"))?;
        let mut playback = Playback::new(&model, Mode::Cafe, 17);
        let default = template(&playback).expect("built-in model has a cafe idle");
        let rules = parse(default.as_bytes(), &playback)?;
        assert_eq!(rules.idle.as_deref(), Some("Cafe_Idle"));
        assert_eq!(rules.walk.as_deref(), Some("Cafe_Walk"));
        assert_eq!(rules.pickup.as_deref(), Some("Formation_Pickup"));
        assert!(rules.tracking);
        let custom = br#"<root main_tree_to_execute="Custom">
            <BehaviorTree ID="Custom"><ReactiveFallback>
                <Sequence><HasPendingClick/><PlayRandomAnimation clips="Cafe_Reaction;Victory_Start"/></Sequence>
                <LoopAnimation clip="Formation_Idle"/>
            </ReactiveFallback></BehaviorTree>
        </root>"#;
        let config = parse(custom, &playback)?;
        assert!(config.walk.is_none() && !config.tracking);
        playback.set_cafe_clips(
            config.idle.as_deref().unwrap(),
            None,
            None,
            &config.reactions,
        );
        assert_eq!(playback.clip_name(), Some("Formation_Idle"));
        playback.event(Event::Click);
        assert!(matches!(
            playback.clip_name(),
            Some("Cafe_Reaction" | "Victory_Start")
        ));
        Ok(())
    }
}
