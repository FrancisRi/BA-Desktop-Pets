use ba_desktop_pets_core::Mode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs, io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash},
        Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW},
        System::WindowsProgramming::GetPrivateProfileStringW,
    },
    core::PCWSTR,
};

pub const MAXIMUM: usize = 5;

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ModelRow {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub active: bool,
    pub mode: Mode,
    pub zoom: f32,
    pub position: Option<[f32; 2]>,
    #[serde(rename = "activationOrder")]
    pub activation_order: u64,
}

impl Default for ModelRow {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            path: PathBuf::new(),
            active: false,
            mode: Mode::Cafe,
            zoom: 1.0,
            position: None,
            activation_order: 0,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Profile {
    pub characters: Vec<ModelRow>,
    pub selected: String,
    pub options: Value,
    pub models_directory: Option<PathBuf>,
    pub removed_bundled_models: Vec<String>,
    #[serde(rename = "bundled_removed", skip_serializing)]
    shiroko_removed_in_old_profile: bool,
    layout: u32,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            characters: Vec::new(),
            selected: String::new(),
            options: defaults(),
            models_directory: None,
            removed_bundled_models: Vec::new(),
            shiroko_removed_in_old_profile: false,
            layout: 0,
        }
    }
}

impl Profile {
    pub fn load(path: &Path) -> io::Result<(Self, bool)> {
        match read_optional::<Self>(path)? {
            Some(mut profile) => {
                profile.fill_defaults();
                Ok((profile, false))
            }
            None => Ok((Self::default(), true)),
        }
    }

    fn fill_defaults(&mut self) {
        if std::mem::take(&mut self.shiroko_removed_in_old_profile) {
            self.mark_bundled_removed("Shiroko.glb");
        }
        let stored = std::mem::replace(&mut self.options, defaults());
        if let Some(values) = stored.as_object() {
            for (key, value) in values {
                if key == "promptSubmit" {
                    self.options[key] =
                        json!(super::notifications::PromptSubmit::from_value(value));
                } else if self
                    .options
                    .get(key)
                    .is_some_and(|default| same_type(default, value))
                {
                    self.options[key] = value.clone();
                }
            }
        }
    }

    pub fn encode(&self, default_models: Option<&Path>) -> io::Result<Vec<u8>> {
        if let Some(folder) = default_models
            && self.models_directory.is_none()
        {
            let mut portable = self.clone();
            for row in &mut portable.characters {
                if let (Some(parent), Some(name)) = (row.path.parent(), row.path.file_name())
                    && same_path(parent, folder)
                {
                    row.path = Path::new("model").join(name);
                }
            }
            return Ok(serde_json::to_vec_pretty(&portable)?);
        }
        Ok(serde_json::to_vec_pretty(self)?)
    }

    pub fn mark_migrated(&mut self) {
        self.layout = 1;
    }

    pub fn mark_bundled_removed(&mut self, name: &str) {
        if !self
            .removed_bundled_models
            .iter()
            .any(|removed| removed == name)
        {
            self.removed_bundled_models.push(name.to_owned());
        }
    }

    fn omitted(&self, file: &Path) -> bool {
        !self.removed_bundled_models.is_empty()
            && bundled_model(file).is_some_and(|name| {
                self.removed_bundled_models
                    .iter()
                    .any(|removed| removed == name)
            })
    }

    pub fn load_release(
        path: &Path,
        program: &Path,
        allow_recovery: bool,
    ) -> io::Result<(Self, bool)> {
        let (mut profile, fresh) = Self::load(path)?;
        if profile.layout == 1 {
            profile.restore_model_paths(program);
            return Ok((profile, false));
        }
        let directory = path
            .parent()
            .ok_or_else(|| io::Error::other("无法定位资料目录"))?;
        let library: LegacyLibrary =
            read_optional(&directory.join("model-library.json"))?.unwrap_or_default();
        if library.bundled_removed {
            profile.mark_bundled_removed("Shiroko.glb");
        }
        let default = program.join("model");
        let models = library
            .directory
            .as_ref()
            .map(|path| resolve(program, path))
            .unwrap_or_else(|| default.clone());
        profile.models_directory = (!same_path(&models, &default)).then_some(models.clone());
        Ini::load(&directory.join("settings.ini"), &mut profile.options);

        fs::create_dir_all(&models)?;
        let mut directories = vec![program.join("models"), directory.join("models")];
        directories.extend(
            library
                .previous_directories
                .iter()
                .map(|path| resolve(program, path)),
        );
        if allow_recovery {
            for legacy in [program.join("data"), program.join("build/bin/data")] {
                if same_path(&legacy, directory) {
                    continue;
                }
                let records = legacy.join("characters.json");
                let Some(old) = read_optional::<Profile>(&records)? else {
                    continue;
                };
                if profile.characters.is_empty() {
                    profile.selected = old.selected;
                }
                let was_empty = profile.characters.is_empty();
                for mut row in old.characters {
                    if !was_empty {
                        row.active = false;
                    }
                    if !row.path.is_absolute() {
                        let standard = resolve(program, &row.path);
                        row.path = if standard.is_file() {
                            standard
                        } else {
                            resolve(&legacy, &row.path)
                        };
                    }
                    if !profile
                        .characters
                        .iter()
                        .any(|known| known.id == row.id || same_path(&known.path, &row.path))
                    {
                        profile.characters.push(row);
                    }
                }
                if !library.unified_layout {
                    directories.push(legacy.join("models"));
                }
                copy_behaviors(&legacy, directory)?;
            }
        }
        let has_history = !fresh
            || !profile.characters.is_empty()
            || library.unified_layout
            || library.bundled_removed;
        let mut ids = std::collections::HashSet::new();
        profile
            .characters
            .retain(|row| !row.id.is_empty() && is_glb(&row.path) && ids.insert(row.id.clone()));
        for row in &mut profile.characters {
            if !row.path.is_absolute() {
                let direct = resolve(program, &row.path);
                row.path = if direct.is_file() {
                    direct
                } else {
                    resolve(directory, &row.path)
                };
            }
            match fs::read(&row.path) {
                Ok(bytes) => row.path = import(&models, &row.path, &bytes)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => row.active = false,
                Err(error) => return Err(error),
            }
        }
        if !library.unified_layout {
            directories.push(program.to_path_buf());
            for source in directories {
                if !source.is_dir() || same_path(&source, &models) {
                    continue;
                }
                for entry in fs::read_dir(source)? {
                    let entry = entry?.path();
                    if !entry.is_file() || !is_glb(&entry) {
                        continue;
                    }
                    if profile.omitted(&entry) {
                        continue;
                    }
                    let destination = import(&models, &entry, &fs::read(&entry)?)?;
                    profile.add(destination, false);
                }
            }
        }
        profile.next_activation();
        profile.layout = 1;
        if !fresh {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            fs::copy(
                path,
                directory.join(format!("characters.before-rust-{stamp}.json")),
            )?;
        }
        Ok((profile, !has_history))
    }

    fn restore_model_paths(&mut self, program: &Path) {
        for row in &mut self.characters {
            if !row.path.is_absolute() {
                row.path = resolve(program, &row.path);
            }
        }
        if self.models_directory.is_some() {
            return;
        }
        let folder = program.join("model");
        for index in 0..self.characters.len() {
            let path = &self.characters[index].path;
            let Some(name) = path.file_name() else {
                continue;
            };
            // Older versions saved an absolute path even for the default library.
            if !path
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|parent| parent.eq_ignore_ascii_case("model"))
                || !fs::metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
            {
                continue;
            }
            let candidate = folder.join(name);
            if owns(&folder, &candidate)
                && !self.characters.iter().enumerate().any(|(other, row)| {
                    other != index
                        && (same_path(&candidate, &row.path)
                            || (!row.path.is_file() && row.path.file_name() == Some(name)))
                })
            {
                self.characters[index].path = candidate;
            }
        }
    }

    pub fn add(&mut self, path: PathBuf, active: bool) -> usize {
        if let Some(index) = self
            .characters
            .iter()
            .position(|row| same_path(&row.path, &path))
        {
            return index;
        }
        let id = (1_u64..)
            .map(|n| n.to_string())
            .find(|id| self.characters.iter().all(|row| row.id != *id))
            .expect("a free model identifier exists");
        let name = display_name(&path);
        if self.selected.is_empty() || active {
            self.selected.clone_from(&id);
        }
        let order = if active { self.next_activation() } else { 0 };
        self.characters.push(ModelRow {
            id,
            name,
            path,
            active,
            activation_order: order,
            ..Default::default()
        });
        self.characters.len() - 1
    }

    pub fn active(&self) -> usize {
        self.characters.iter().filter(|row| row.active).count()
    }

    pub fn next_activation(&mut self) -> u64 {
        let mut active: Vec<_> = self
            .characters
            .iter_mut()
            .filter(|row| row.active)
            .collect();
        active.sort_by_key(|row| (row.activation_order == 0, row.activation_order));
        let count = active.len() as u64;
        for (index, row) in active.into_iter().enumerate() {
            row.activation_order = index as u64 + 1;
        }
        count + 1
    }

    pub fn scan(&mut self, folder: &Path) -> io::Result<()> {
        let mut paths: Vec<_> = fs::read_dir(folder)?
            .filter_map(Result::ok)
            .map(|file| file.path())
            .filter(|path| owns(folder, path) && !self.omitted(path))
            .collect();
        paths.sort();
        for path in paths {
            self.add(path, false);
        }
        self.characters
            .retain(|row| row.active || !row.path.starts_with(folder) || row.path.is_file());
        if self.characters.iter().all(|row| row.id != self.selected) {
            self.selected = self
                .characters
                .first()
                .map_or_else(String::new, |row| row.id.clone());
        }
        Ok(())
    }

    pub fn copy_model_paths(&self, folder: &Path) -> io::Result<Vec<PathBuf>> {
        fs::create_dir_all(folder)?;
        self.characters
            .iter()
            .map(|row| {
                if row
                    .path
                    .parent()
                    .is_some_and(|parent| same_path(parent, folder))
                {
                    return Ok(row.path.clone());
                }
                match fs::read(&row.path) {
                    Ok(data) => import(folder, &row.path, &data),
                    Err(error) if error.kind() == io::ErrorKind::NotFound && !row.active => {
                        Ok(row.path.clone())
                    }
                    Err(error) => Err(error),
                }
            })
            .collect()
    }
}

pub fn write_profile(path: &Path, data: &[u8]) -> io::Result<()> {
    let staging = path.with_extension("tmp");
    fs::write(&staging, data)?;
    fs::rename(staging, path)
}

pub fn bundled_model(path: &Path) -> Option<&'static str> {
    let current = ba_desktop_pets_core::default_model();
    let filename = format!("{}.glb", display_name(path));
    let (file, sha256) = if filename.eq_ignore_ascii_case(current.file) {
        (current.file, current.sha256)
    } else if filename.eq_ignore_ascii_case("Shiroko.glb") {
        (
            "Shiroko.glb",
            "3D9E5C74A3E85833631F734100B5773765395902BFEA8997DE9AA430385F10AD",
        )
    } else {
        return None;
    };
    let bytes = fs::read(path).ok()?;
    let mut digest = [0; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, &bytes, &mut digest) }
        .ok()
        .ok()?;
    let actual: String = digest.iter().map(|byte| format!("{byte:02X}")).collect();
    actual.eq_ignore_ascii_case(sha256).then_some(file)
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LegacyLibrary {
    directory: Option<PathBuf>,
    previous_directories: Vec<PathBuf>,
    unified_layout: bool,
    bundled_removed: bool,
}

fn read_optional<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match fs::read(path) {
        Ok(data) => Ok(Some(serde_json::from_slice(
            data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data),
        )?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn resolve(directory: &Path, path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        directory.join("model")
    } else if path.is_absolute() {
        path.to_path_buf()
    } else {
        directory.join(path)
    }
}

pub fn migrate_legacy(source: &Path, models: &Path) -> io::Result<Profile> {
    let saved = fs::read(source.join("characters.json"))?;
    let mut profile: Profile =
        serde_json::from_slice(saved.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&saved))?;
    profile.fill_defaults();
    Ini::load(&source.join("settings.ini"), &mut profile.options);
    let program = source.parent().unwrap_or(source);
    let mut seen = std::collections::HashSet::new();
    profile
        .characters
        .retain(|row| !row.id.is_empty() && is_glb(&row.path) && seen.insert(row.id.clone()));
    let mut active = 0;
    for row in &mut profile.characters {
        let file = if row.path.is_absolute() {
            row.path.clone()
        } else {
            [program.join(&row.path), source.join(&row.path)]
                .into_iter()
                .find(|candidate| candidate.is_file())
                .unwrap_or_else(|| program.join(&row.path))
        };
        match fs::read(&file) {
            Ok(bytes) => row.path = import(models, &file, &bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                row.path = file;
                row.active = false;
            }
            Err(error) => return Err(error),
        }
        row.zoom = row.zoom.clamp(0.45, 1.65);
        if row.active {
            active += 1;
            row.active = active <= MAXIMUM;
        }
    }
    profile.next_activation();
    Ok(profile)
}

pub fn copy_behaviors(source: &Path, destination: &Path) -> io::Result<()> {
    let source = source.join("behavior");
    let destination = destination.join("behavior");
    if !source.is_dir() || same_path(&source, &destination) {
        return Ok(());
    }
    fs::create_dir_all(&destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if entry.file_type()?.is_file()
            && name
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with(".bt.xml")
        {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(destination.join(name))
            {
                Ok(mut file) => {
                    io::copy(&mut fs::File::open(entry.path())?, &mut file)?;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}
struct Ini(Vec<u16>);

impl Ini {
    fn load(path: &Path, options: &mut Value) {
        if !path.is_file() {
            return;
        }
        let ini = Self(path.as_os_str().encode_wide().chain([0]).collect());
        let walking = ini.flag("Behavior", "Walking").unwrap_or(true);
        for (key, section, field, fallback) in [
            ("wandering", "Behavior", "Wandering", walking),
            ("battleWalking", "Behavior", "BattleWalking", walking),
            ("look", "Behavior", "Tracking", true),
            (
                "cafeTracking",
                "Three",
                "CafeTracking",
                ini.flag("Behavior", "Tracking").unwrap_or(true),
            ),
            ("follow", "Three", "Follow", false),
            ("inspectionMode", "Three", "InspectionMode", false),
            ("rightDragRotation", "Three", "RightDragRotation", true),
            ("menuHintDismissed", "UI", "MenuHintDismissed", false),
        ] {
            options[key] = json!(ini.flag(section, field).unwrap_or(fallback));
        }
        if let Some(style) = ini
            .value("Three", "CafeLookMode")
            .filter(|style| matches!(style.as_str(), "threshold" | "smooth"))
        {
            options["cafeLookMode"] = json!(style);
        }
        for (key, section, field, min, max) in [
            ("renderQuality", "Three", "RenderQuality", 0, 2),
            ("outlineMode", "Three", "OutlineMode", 0, 2),
            ("bubbleOpacity", "Messages", "Opacity", 0, 100),
            ("bubbleBlur", "Messages", "Blur", 0, 24),
        ] {
            if let Some(value) = ini
                .value(section, field)
                .and_then(|v| v.parse::<i32>().ok())
                .filter(|value| (min..=max).contains(value))
            {
                options[key] = json!(value);
            }
        }
        if let Some(middle) = ini
            .value("Three", "FollowBodies")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| (3.0..=5.0).contains(v))
        {
            options["followNear"] = json!(middle - 1.0);
            options["followFar"] = json!(middle + 1.0);
        }
        for (key, section, field, min, max) in [
            ("idleSeconds", "Behavior", "InputIdleSeconds", 1.0, 300.0),
            (
                "activeSeconds",
                "Behavior",
                "ContinuedInputSeconds",
                0.0,
                120.0,
            ),
            ("followNear", "Three", "FollowNear", 0.0, 20.0),
            ("followFar", "Three", "FollowFar", 0.5, 20.0),
            ("moveInterval", "Three", "MoveInterval", 1.0, 600.0),
            ("moveBodies", "Three", "MoveBodies", 0.5, 20.0),
            ("skillProbability", "Three", "SkillProbability", 0.0, 100.0),
            ("clickProbability", "Three", "ClickProbability", 0.0, 100.0),
            ("keyboardIdle", "Three", "KeyboardIdle", 1.0, 3600.0),
            ("outlineWidth", "Three", "OutlineWidth", 10.0, 300.0),
            ("walkTimeJitter", "Three", "WalkTimeJitter", 0.0, 50.0),
            (
                "walkDistanceJitter",
                "Three",
                "WalkDistanceJitter",
                0.0,
                50.0,
            ),
        ] {
            if let Some(value) = ini
                .value(section, field)
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|value| (min..=max).contains(value))
            {
                options[key] = json!(value);
            }
        }
        if options["followNear"].as_f64() > options["followFar"].as_f64() {
            options["followNear"] = json!(3.0);
            options["followFar"] = json!(5.0);
        }
    }

    fn value(&self, section: &str, key: &str) -> Option<String> {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
        let (section, key) = (wide(section), wide(key));
        let mut value = [0; 128];
        let size = unsafe {
            GetPrivateProfileStringW(
                PCWSTR(section.as_ptr()),
                PCWSTR(key.as_ptr()),
                None,
                Some(&mut value),
                PCWSTR(self.0.as_ptr()),
            )
        };
        (size > 0).then(|| String::from_utf16_lossy(&value[..size as usize]))
    }

    fn flag(&self, section: &str, key: &str) -> Option<bool> {
        self.value(section, key)
            .and_then(|value| value.parse::<i32>().ok())
            .map(|value| value != 0)
    }
}

fn same_type(a: &Value, b: &Value) -> bool {
    (a.is_boolean() && b.is_boolean())
        || (a.is_number() && b.is_number())
        || (a.is_string() && b.is_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_settings_survive_reload_and_legacy_profiles_keep_the_default() {
        let mut profile = Profile::default();
        let configured =
            json!({"actions":["bubble","mode"],"mode":"battle","animation":"ex","text":"收到！"});
        profile.options["promptSubmit"] = configured.clone();
        let mut restored: Profile = serde_json::from_slice(&profile.encode(None).unwrap()).unwrap();
        restored.fill_defaults();
        assert_eq!(restored.options["promptSubmit"], configured);
        for action in ["bubble", "animation", "mode"] {
            restored.options = json!({"promptSubmit":{"action":action,"text":"收到！","mode":"battle","animation":"ex"}});
            restored.fill_defaults();
            let mut expected = configured.clone();
            expected["actions"] = json!([action]);
            assert_eq!(restored.options["promptSubmit"], expected);
        }
        restored.options = json!({"promptSubmit":{"actions":[],"action":"bubble"}});
        restored.fill_defaults();
        assert_eq!(restored.options["promptSubmit"]["actions"], json!([]));
        for options in [
            json!({}),
            json!({"promptSubmit":{"text":"   "}}),
            json!({"promptSubmit":{"action":"unknown"}}),
        ] {
            restored.options = options;
            restored.fill_defaults();
            assert_eq!(restored.options["promptSubmit"], defaults()["promptSubmit"]);
        }
    }

    #[test]
    fn moving_a_portable_library_keeps_existing_character_records() -> io::Result<()> {
        let fixture = std::env::temp_dir().join(format!("ba-pets-portable-{}", std::process::id()));
        let old = fixture.join("old");
        let moved = fixture.join("moved");
        fs::create_dir_all(old.join("data"))?;
        fs::create_dir_all(old.join("model"))?;
        let model = old.join("model/Local.glb");
        fs::write(&model, b"local model")?;
        fs::write(
            old.join("data/characters.json"),
            serde_json::to_vec(&json!({"layout":1,"selected":"custom","characters":[{
                "id":"custom","name":"Custom name","path":model,"mode":"battle",
                "active":true,"zoom":1.26,"activationOrder":1
            }]}))?,
        )?;
        fs::rename(&old, &moved)?;
        let records = moved.join("data/characters.json");
        let (mut profile, _) = Profile::load_release(&records, &moved, true)?;
        profile.scan(&moved.join("model"))?;
        write_profile(&records, &profile.encode(Some(&moved.join("model")))?)?;
        let stored: Profile = read_optional(&records)?.unwrap();
        assert_eq!(
            stored.characters[0].path,
            Path::new("model").join("Local.glb")
        );
        let relocated = fixture.join("relocated");
        fs::rename(&moved, &relocated)?;
        let (profile, _) =
            Profile::load_release(&relocated.join("data/characters.json"), &relocated, true)?;
        let result = (profile.characters.len(), profile.selected.clone());
        let row = &profile.characters[0];
        let properties = (
            row.name.clone(),
            row.active,
            row.zoom,
            row.mode,
            row.path.clone(),
        );
        fs::remove_dir_all(fixture)?;
        assert_eq!(result, (1, "custom".into()));
        assert_eq!(
            properties,
            (
                "Custom name".into(),
                true,
                1.26,
                Mode::Battle,
                relocated.join("model/Local.glb")
            )
        );
        Ok(())
    }

    #[test]
    fn migrate_legacy_profile_preserves_selection_and_source_model() -> io::Result<()> {
        let fixture =
            std::env::temp_dir().join(format!("ba-desktop-pets-migration-{}", std::process::id()));
        let source = fixture.join("old/data");
        let models = fixture.join("preview/rust-models");
        fs::create_dir_all(&source)?;
        fs::create_dir_all(&models)?;
        let old_asset = source.parent().unwrap().join("Existing.glb");
        fs::write(&old_asset, b"original data")?;
        let ini = source.join("settings.ini");
        fs::write(&ini, b"[Behavior]\nWalking=0\nInputIdleSeconds=42\n[Three]\nFollow=1\nCafeLookMode=smooth\nFollowBodies=4\n[Messages]\nOpacity=72\n")?;
        let roster = source.join("characters.json");
        let contents = json!({"selected":"two", "characters":[
            {"id":"one","name":"A","path":"Gone.glb","mode":"cafe","active":true},
            {"id":"two","name":"B","path":"Existing.glb","mode":"battle","active":true,"zoom":1.24,"activationOrder":3}
        ]});
        let roster_data = serde_json::to_vec(&contents)?;
        fs::write(&roster, &roster_data)?;
        let profile = migrate_legacy(&source, &models)?;
        assert_eq!(profile.selected, "two");
        assert!(!profile.characters[0].active);
        let row = &profile.characters[1];
        assert!(row.active);
        assert_eq!(row.mode, Mode::Battle);
        assert_eq!(row.zoom, 1.24);
        assert_eq!(row.activation_order, 1);
        assert_eq!(row.path, models.join("Existing.glb"));
        assert_eq!(fs::read(&row.path)?, b"original data");
        assert_eq!(profile.options["wandering"], false);
        assert_eq!(profile.options["follow"], true);
        assert_eq!(profile.options["idleSeconds"].as_f64(), Some(42.0));
        assert_eq!(profile.options["cafeLookMode"], "smooth");
        assert_eq!(profile.options["followNear"].as_f64(), Some(3.0));
        assert_eq!(profile.options["bubbleOpacity"], 72);
        let relocated = fixture.join("relocated");
        let paths = profile.copy_model_paths(&relocated)?;
        assert_eq!(paths[1], relocated.join("Existing.glb"));
        assert_eq!(fs::read(&paths[1])?, fs::read(&row.path)?);
        assert_eq!(profile.characters[1].path, models.join("Existing.glb"));
        assert_eq!(fs::read(&old_asset)?, b"original data");
        assert_eq!(fs::read(&roster)?, roster_data);
        fs::remove_dir_all(fixture)
    }
}

pub fn is_glb(path: &Path) -> bool {
    path.extension()
        .and_then(|part| part.to_str())
        .is_some_and(|part| part.eq_ignore_ascii_case("glb"))
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
}

pub fn import(folder: &Path, source: &Path, data: &[u8]) -> io::Result<PathBuf> {
    use std::io::Write;
    if owns(folder, source) {
        return Ok(source.to_owned());
    }
    let stem = display_name(source);
    let native_name = source.file_name().unwrap_or_default();
    for item in fs::read_dir(folder)? {
        let path = item?.path();
        if (path.file_name() == Some(native_name) || display_name(&path) == stem)
            && owns(folder, &path)
            && fs::read(&path).is_ok_and(|bytes| bytes == data)
        {
            return Ok(path);
        }
    }
    let safe_stem: String = source
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .take(64)
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let safe_stem = safe_stem.trim_end_matches(['.', ' ']);
    let safe_stem = if safe_stem.is_empty() {
        "model"
    } else {
        safe_stem
    };
    let reserved = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let bare = !reserved
        .iter()
        .any(|word| word.eq_ignore_ascii_case(safe_stem.split('.').next().unwrap_or("")));
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary = folder.join(format!(".import-{}-{stamp:x}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&temporary)?;
    let written = file.write_all(data).and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|()| {
        let from = wide_path(&temporary);
        for number in 0_u64.. {
            let name = if number == 0 && bare {
                format!("{safe_stem}.glb")
            } else {
                format!("{safe_stem} ({number}).glb")
            };
            let destination = folder.join(name);
            let to = wide_path(&destination);
            if unsafe {
                MoveFileExW(
                    PCWSTR(from.as_ptr()),
                    PCWSTR(to.as_ptr()),
                    MOVEFILE_WRITE_THROUGH,
                )
            }
            .is_ok()
            {
                return Ok(destination);
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
            if owns(folder, &destination)
                && fs::read(&destination).is_ok_and(|existing| existing == data)
            {
                return Ok(destination);
            }
        }
        unreachable!()
    });
    let _ = fs::remove_file(temporary);
    result
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn display_name(path: &Path) -> String {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    if let Some((base, suffix)) = name.rsplit_once("--")
        && matches!(suffix.len(), 16 | 64)
        && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return base.to_owned();
    }
    name.into_owned()
}

pub fn owns(folder: &Path, path: &Path) -> bool {
    is_glb(path)
        && path.parent().is_some_and(|parent| {
            same_path(parent, folder)
                || fs::canonicalize(parent)
                    .ok()
                    .zip(fs::canonicalize(folder).ok())
                    .is_some_and(|(parent, folder)| same_path(&parent, &folder))
        })
        && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

pub fn defaults() -> Value {
    json!({"inspectionMode":false, "follow":false, "wandering":true, "cafeTracking":true,
        "cafeLookMode":"threshold", "rightDragRotation":true, "battleWalking":true, "look":true,
        "renderQuality": 2, "idleSeconds":30, "activeSeconds":5,
        "followNear":1, "followFar":5, "moveInterval":10, "moveBodies":5,
        "skillProbability":1, "keyboardIdle":10, "clickProbability":50,
        "walkTimeJitter":50, "walkDistanceJitter":50, "outlineMode":2,"outlineWidth":60,
        "promptSubmit":super::notifications::PromptSubmit::default(),
        "bubbleOpacity":88,"bubbleBlur":8,"bubbleIdleSeconds":0,"menuHintDismissed":false})
}
