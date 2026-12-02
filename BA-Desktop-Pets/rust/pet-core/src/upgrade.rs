use std::{
    fs, io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub const HOME_DIRECTORY: &str = "BA-Desktop-Pets";
pub const LEGACY_HOME_DIRECTORY: &str = "ba_cafe_lite_native";

/// Copy the previous single-file application's data on the first 2.x launch.
/// The source stays intact and existing 2.x data takes precedence.
pub fn migrate_data(legacy_home: &Path, home: &Path) -> io::Result<bool> {
    let source = legacy_home.join("data");
    let destination = home.join("data");
    if !source.join("characters.json").is_file() {
        return Ok(false);
    }
    let empty_destination = match fs::read_dir(&destination) {
        Ok(mut entries) => {
            if entries.next().transpose()?.is_some() {
                return Ok(false);
            }
            true
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) if error.kind() == io::ErrorKind::NotADirectory => return Ok(false),
        Err(error) => return Err(error),
    };
    fs::create_dir_all(home)?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let staging = home.join(format!("data-migration-{}-{nonce}", std::process::id()));
    fs::create_dir(&staging)?;
    let result = (|| {
        copy_directory(&source, &staging)?;
        // A 1.x default library may live beside the old launcher. Retain that
        // managed library rather than treating its models as external imports.
        let records = staging.join("characters.json");
        let bytes = fs::read(&records)?;
        let mut profile: serde_json::Value =
            serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))?;
        if profile["models_directory"].is_null() {
            let library = profile["characters"]
                .as_array()
                .and_then(|rows| {
                    rows.iter()
                        .filter_map(|row| row["path"].as_str())
                        .map(Path::new)
                        .filter(|path| path.is_absolute())
                        .filter_map(Path::parent)
                        .find(|path| {
                            path.file_name()
                                .is_some_and(|name| name.eq_ignore_ascii_case("model"))
                                && path.is_dir()
                        })
                })
                .map(|path| path.to_string_lossy().into_owned());
            if let Some(library) = library {
                profile["models_directory"] = library.into();
                fs::write(records, serde_json::to_vec_pretty(&profile)?)?;
            }
        }
        if empty_destination {
            fs::remove_dir(&destination)?;
        }
        fs::rename(&staging, destination)?;
        Ok(true)
    })();
    if result.is_err() {
        // Only this newly created staging directory is removed on failure.
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn copy_directory(source: &Path, destination: &Path) -> io::Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        if entry.file_name() == "rust-profile.lock" {
            continue;
        }
        let target = destination.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            fs::create_dir(&target)?;
            copy_directory(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_preserves_records_library_and_original_files_without_overwriting_new_data() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ba-desktop-pets-upgrade-{}-{stamp}",
            std::process::id()
        ));
        let legacy = root.join(LEGACY_HOME_DIRECTORY);
        let home = root.join(HOME_DIRECTORY);
        let library = root.join("previous-program/model");
        fs::create_dir_all(legacy.join("data/behavior")).unwrap();
        fs::create_dir_all(&library).unwrap();
        let profile = serde_json::json!({"layout":1,"selected":"pet","characters":[{
            "id":"pet","path":library.join("Kokona.glb"),"mode":"battle","zoom":1.26,"active":true
        }],"options":{"follow":true}});
        let original = serde_json::to_vec(&profile).unwrap();
        fs::write(legacy.join("data/characters.json"), &original).unwrap();
        fs::write(legacy.join("data/behavior/pet.bt.xml"), b"behavior").unwrap();
        fs::create_dir_all(home.join("data")).unwrap();
        assert!(migrate_data(&legacy, &home).unwrap());
        let migrated: serde_json::Value =
            serde_json::from_slice(&fs::read(home.join("data/characters.json")).unwrap()).unwrap();
        assert_eq!(migrated["characters"], profile["characters"]);
        assert_eq!(migrated["options"], profile["options"]);
        assert_eq!(
            migrated["models_directory"],
            library.to_string_lossy().as_ref()
        );
        assert_eq!(
            fs::read(home.join("data/behavior/pet.bt.xml")).unwrap(),
            b"behavior"
        );
        assert_eq!(
            fs::read(legacy.join("data/characters.json")).unwrap(),
            original
        );
        fs::write(home.join("data/characters.json"), b"new user data").unwrap();
        assert!(!migrate_data(&legacy, &home).unwrap());
        assert_eq!(
            fs::read(home.join("data/characters.json")).unwrap(),
            b"new user data"
        );
        assert!(!migrate_data(&root.join("missing"), &root.join("fresh")).unwrap());
        fs::remove_dir_all(root).unwrap();
    }
}
