use serde_json::{Value, json};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, value};

#[derive(Clone, Copy)]
enum Preset {
    Claude,
    Cursor,
    Codex,
}

const CURSOR_MARKER: &str = " # BA Desktop Pets";
const LEGACY_CURSOR_MARKER: &str = " # BA-Cafe-Pets-Rust";
const CODEX_EVENTS: [&str; 3] = ["UserPromptSubmit", "Stop", "Interrupt"];
const CODEX_SHELL: &str = "powershell.exe -NoProfile -NonInteractive -EncodedCommand ";
const CODEX_MARKER: &str = "# BA Desktop Pets Codex hook\r\n";
const LEGACY_CODEX_MARKER: &str = "# BA-Cafe-Pets Codex hook\r\n";

pub fn install(name: &str, executable: &Path, data: &Path) -> io::Result<String> {
    let root = env::var_os("USERPROFILE").map(PathBuf::from);
    if name == "codex" {
        let home = env::var_os("CODEX_HOME")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .or_else(|| root.map(|root| root.join(".codex")))
            .ok_or_else(|| io::Error::other("无法定位 Codex 配置目录"))?;
        let file = install_codex(&home, executable, data)?;
        return Ok(format!(
            "已更新 {}。请在 Codex 的设置中审核并信任新 Hook。",
            file.display()
        ));
    }
    let (preset, file, label) = match name {
        "claude-code" => {
            let claude = env::var_os("CLAUDE_CONFIG_DIR")
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
                .or_else(|| root.map(|root| root.join(".claude")));
            (
                Preset::Claude,
                claude.map(|dir| dir.join("settings.json")),
                "Claude Code",
            )
        }
        "cursor" => (
            Preset::Cursor,
            root.map(|root| root.join(".cursor/hooks.json")),
            "Cursor",
        ),
        _ => return Err(io::Error::other("未知 Agent 预设")),
    };
    let file = file.ok_or_else(|| io::Error::other("无法定位 Agent 配置目录"))?;
    install_json(preset, &file, executable, data)?;
    Ok(format!("已连接 {label}，配置位于 {}。", file.display()))
}

fn install_json(preset: Preset, file: &Path, executable: &Path, data: &Path) -> io::Result<()> {
    let bytes = read_optional(file)?;
    let mut settings = if let Some(contents) = &bytes {
        serde_json::from_slice(contents.strip_prefix(b"\xef\xbb\xbf").unwrap_or(contents))?
    } else {
        json!({})
    };
    let before = settings.clone();
    let object = settings.as_object_mut().ok_or_else(format_error)?;
    if matches!(preset, Preset::Cursor) {
        object.entry("version").or_insert(json!(1));
    }
    let hooks = object
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(format_error)?;
    let executable = executable
        .to_str()
        .ok_or_else(|| io::Error::other("程序路径包含无法转换的字符"))?;
    let data = data
        .to_str()
        .ok_or_else(|| io::Error::other("资料路径包含无法转换的字符"))?;
    let (events, handler) = match preset {
        Preset::Claude => (
            ["UserPromptSubmit", "Stop", "StopFailure"],
            json!({"type":"command","command":executable,
            "args":["--data-dir",data,"--agent-hook","claude-code"],"timeout":5}),
        ),
        Preset::Cursor => {
            let quote = |value: &str| format!("'{}'", value.replace('\'', "''"));
            let script = format!(
                "& {{ $OutputEncoding = [System.Text.UTF8Encoding]::new($false); $lines = @($input); if ($lines.Count -eq 0) {{ $lines = [IO.StreamReader]::new([Console]::OpenStandardInput(), [Text.Encoding]::UTF8).ReadToEnd() }}; $lines | & {} --data-dir {} --agent-hook cursor }}{CURSOR_MARKER}",
                quote(executable),
                quote(data)
            );
            (
                ["beforeSubmitPrompt", "afterAgentResponse", "stop"],
                json!({"command":script,"timeout":5}),
            )
        }
        Preset::Codex => (
            CODEX_EVENTS,
            json!({"type":"command","command":codex_command(executable,data)?,"timeout":5}),
        ),
    };
    for event in events {
        let mut handler = handler.clone();
        if event == "Interrupt" {
            handler["timeout"] = json!(3);
        }
        let list = hooks
            .entry(event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(format_error)?;
        if matches!(preset, Preset::Cursor) {
            list.retain(|current| current != &handler && !owned(preset, current));
            list.push(handler.clone());
        } else {
            if list.iter().any(|group| !group["hooks"].is_array()) {
                return Err(format_error());
            }
            let mut inserted = false;
            list.retain_mut(|group| {
                let handlers = group["hooks"].as_array_mut().expect("validated hook group");
                let updated = handlers
                    .iter()
                    .any(|current| current == &handler || owned(preset, current));
                if updated {
                    handlers.retain(|current| current != &handler && !owned(preset, current));
                    if !inserted {
                        handlers.push(handler.clone());
                        inserted = true;
                    }
                }
                !updated || !handlers.is_empty()
            });
            if !inserted {
                list.push(json!({"hooks":[handler]}));
            }
        }
    }
    if settings != before {
        let mut output = serde_json::to_vec_pretty(&settings)?;
        output.push(b'\n');
        save(file, bytes.as_deref(), &output)?;
    }
    Ok(())
}

fn owned(preset: Preset, handler: &Value) -> bool {
    let Some(command) = handler["command"].as_str() else {
        return false;
    };
    match preset {
        Preset::Cursor => {
            command.ends_with(CURSOR_MARKER)
                || command.ends_with(LEGACY_CURSOR_MARKER)
                || owned_legacy_cursor(command)
        }
        Preset::Codex => owned_codex(command),
        Preset::Claude => handler["args"].as_array().is_some_and(|args| {
            let hook: &[Value] = match args.as_slice() {
                [flag, _, tail @ ..] if flag == "--data-dir" => tail,
                args => args,
            };
            hook == [json!("--agent-hook"), json!("claude-code")]
                && Path::new(command)
                    .file_name()
                    .and_then(|filename| filename.to_str())
                    .is_some_and(app_filename)
        }),
    }
}

fn install_codex(home: &Path, executable: &Path, data: &Path) -> io::Result<PathBuf> {
    let config = home.join("config.toml");
    let json = home.join("hooks.json");
    if let Some(original) = read_optional(&config)? {
        let text = std::str::from_utf8(&original).map_err(io::Error::other)?;
        let mut parsed = text
            .trim_start_matches('\u{feff}')
            .parse::<DocumentMut>()
            .map_err(io::Error::other)?;
        if !json.exists()
            && let Some(hooks) = parsed.get_mut("hooks").and_then(Item::as_table_mut)
            && hooks
                .iter()
                .any(|(name, event)| name != "state" && event.is_array_of_tables())
            && CODEX_EVENTS
                .iter()
                .all(|name| hooks.get(name).is_none_or(Item::is_array_of_tables))
        {
            let command = codex_command(&executable.to_string_lossy(), &data.to_string_lossy())?;
            for event in CODEX_EVENTS {
                let groups = hooks
                    .entry(event)
                    .or_insert(Item::ArrayOfTables(ArrayOfTables::new()))
                    .as_array_of_tables_mut()
                    .expect("validated Codex event tables");
                let mut installed = false;
                let mut emptied = Vec::new();
                for (group_index, group) in groups.iter_mut().enumerate() {
                    let Some(handlers) = group
                        .get_mut("hooks")
                        .and_then(Item::as_array_of_tables_mut)
                    else {
                        continue;
                    };
                    let owned = |handler: &Table| {
                        handler
                            .get("command")
                            .and_then(Item::as_str)
                            .is_some_and(owned_codex)
                    };
                    let keep = (!installed)
                        .then(|| handlers.iter().position(owned))
                        .flatten();
                    if let Some(index) = keep {
                        let handler = handlers
                            .get_mut(index)
                            .expect("index belongs to the hook table");
                        if handler["command"].as_str() != Some(&command) {
                            handler["command"] = value(&command);
                        }
                        installed = true;
                    }
                    let before = handlers.len();
                    let mut index = 0;
                    handlers.retain(|handler| {
                        let selected = keep == Some(index);
                        index += 1;
                        selected || !owned(handler)
                    });
                    if before > 0 && handlers.is_empty() {
                        emptied.push(group_index);
                    }
                }
                for index in emptied.into_iter().rev() {
                    groups.remove(index);
                }
                if !installed {
                    let mut handler = Table::new();
                    handler["type"] = value("command");
                    handler["command"] = value(&command);
                    handler["timeout"] = value(if event == "Interrupt" { 3 } else { 5 });
                    let mut handlers = ArrayOfTables::new();
                    handlers.push(handler);
                    let mut group = Table::new();
                    group["hooks"] = Item::ArrayOfTables(handlers);
                    groups.push(group);
                }
            }
            let output = parsed.to_string();
            if output != text.trim_start_matches('\u{feff}') {
                let output = if text.starts_with('\u{feff}') {
                    format!("\u{feff}{output}")
                } else {
                    output
                };
                save(&config, Some(&original), output.as_bytes())?;
            }
            return Ok(config);
        }
    }
    install_json(Preset::Codex, &json, executable, data)?;
    Ok(json)
}

fn owned_codex(command: &str) -> bool {
    if let Some(encoded) = command.strip_prefix(CODEX_SHELL) {
        return base64::decode(encoded).is_ok_and(|script| {
            [CODEX_MARKER, LEGACY_CODEX_MARKER].iter().any(|marker| {
                let marker: Vec<_> = marker.encode_utf16().flat_map(u16::to_le_bytes).collect();
                script.starts_with(&marker)
            })
        });
    }
    let Some(prefix) = command.strip_suffix(" --codex-hook") else {
        return false;
    };
    if let Some((program, flags)) = prefix
        .strip_prefix('"')
        .and_then(|prefix| prefix.split_once('"'))
    {
        preview_executable(program)
            && (flags.is_empty()
                || flags
                    .strip_prefix(" --data-dir \"")
                    .and_then(|data| data.strip_suffix('"'))
                    .is_some_and(|data| !data.is_empty() && !data.contains('"')))
    } else {
        !prefix.contains(['"', '&', '|', '<', '>']) && preview_executable(prefix)
    }
}

fn owned_legacy_cursor(command: &str) -> bool {
    command.starts_with("& { $OutputEncoding = [System.Text.UTF8Encoding]::new($false); ")
        && command
            .strip_suffix(" --agent-hook cursor }")
            .and_then(|shell| shell.rsplit_once("; $lines | & '"))
            .and_then(|(_, path)| path.strip_suffix('\''))
            .is_some_and(|path| preview_executable(&path.replace("''", "'")))
}

fn preview_executable(command: &str) -> bool {
    Path::new(command)
        .file_name()
        .and_then(|file| file.to_str())
        .is_some_and(app_filename)
}

fn app_filename(file: &str) -> bool {
    let name = file.to_ascii_lowercase();
    if matches!(
        name.as_str(),
        "ba desktop pets-rust.exe"
            | "ba desktop pets.exe"
            | "ba-desktop-pets-core.exe"
            | "ba-cafe-pets-rust.exe"
            | "ba-cafe-pets.exe"
            | "ba-cafe-pet-core.exe"
    ) {
        return true;
    }
    let Some(version) = name
        .strip_prefix("ba-desktop-pets-")
        .or_else(|| name.strip_prefix("ba-cafe-pets-"))
        .and_then(|name| name.strip_suffix("-x64.exe"))
    else {
        return false;
    };
    let components: Vec<_> = version.split('.').collect();
    components.len() == 3
        && components
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn codex_command(executable: &str, data: &str) -> io::Result<String> {
    if executable.contains(['"', '\r', '\n']) || data.contains(['"', '\r', '\n']) {
        return Err(io::Error::other(
            "Codex Hook 的程序和资料路径不能含有引号或换行",
        ));
    }
    let quote = |value: &str| format!("'{}'", value.replace('\'', "''"));
    // A command beginning with a quoted executable is parsed differently by
    // cmd.exe when the following arguments include more Windows path quotes.
    let script = format!(
        "{CODEX_MARKER}\
         $ErrorActionPreference = 'Stop'\r\n\
         $utf8 = [System.Text.UTF8Encoding]::new($false)\r\n\
         $OutputEncoding = $utf8\r\n\
         $payload = [IO.StreamReader]::new([Console]::OpenStandardInput(), $utf8).ReadToEnd()\r\n\
         $payload | & {} --data-dir {} --codex-hook\r\n\
         exit $LASTEXITCODE",
        quote(executable),
        quote(data),
    );
    let bytes: Vec<_> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    Ok(format!("{CODEX_SHELL}{}", base64::encode(bytes)))
}

fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn save(file: &Path, before: Option<&[u8]>, data: &[u8]) -> io::Result<()> {
    let parent = file
        .parent()
        .ok_or_else(|| io::Error::other("无法定位配置目录"))?;
    fs::create_dir_all(parent)?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    if read_optional(file)?.as_deref() != before {
        return Err(io::Error::other("Agent 配置刚刚发生变化，请再次连接"));
    }
    if let Some(contents) = before {
        fs::write(
            file.with_extension(format!("before-ba-desktop-pets-{timestamp}.bak")),
            contents,
        )?;
    }
    let staging = file.with_extension(format!("ba-desktop-pets-{timestamp}.tmp"));
    fs::write(&staging, data)?;
    fs::rename(staging, file)
}

fn format_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Agent 配置需要是 JSON 对象，Hook 列表需要是数组",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnecting_replaces_legacy_codex_hooks_with_the_renamed_executable() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = env::temp_dir().join(format!(
            "ba-desktop-pets-hooks-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("hooks.json");
        let old_script: Vec<_> = format!("{LEGACY_CODEX_MARKER}old command")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let encoded = format!("{CODEX_SHELL}{}", base64::encode(old_script));
        let old = json!({"hooks":{"UserPromptSubmit":[{"hooks":[
            {"type":"command","command":r#""C:\Old\BA-Cafe-Pets.exe" --codex-hook"#},
            {"type":"command","command":encoded},
            {"type":"command","command":"unrelated.exe"}
        ]}]}});
        fs::write(&file, serde_json::to_vec(&old).unwrap()).unwrap();
        let executable = Path::new(r"C:\Programs\BA Desktop Pets\BA Desktop Pets.exe");
        let data = root.join("user data");
        install_json(Preset::Codex, &file, executable, &data).unwrap();
        install_json(Preset::Codex, &file, executable, &data).unwrap();
        let current: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let hooks = current["hooks"]["UserPromptSubmit"][0]["hooks"]
            .as_array()
            .unwrap();
        assert_eq!(hooks.len(), 2);
        assert!(hooks.iter().any(|hook| hook["command"] == "unrelated.exe"));
        let managed: Vec<_> = hooks
            .iter()
            .filter(|hook| owned(Preset::Codex, hook))
            .collect();
        assert_eq!(managed.len(), 1);
        assert_eq!(
            managed[0]["command"],
            codex_command(&executable.to_string_lossy(), &data.to_string_lossy()).unwrap()
        );
        assert!(app_filename("BA Desktop Pets.exe"));
        assert!(app_filename("BA-Desktop-Pets-2.0.0-x64.exe"));
        assert!(app_filename("BA-Cafe-Pets-1.1.17-x64.exe"));
        assert!(!app_filename("some-other-pets.exe"));
        assert!(owned(
            Preset::Cursor,
            &json!({"command":format!("old cursor command{LEGACY_CURSOR_MARKER}")})
        ));
        fs::remove_dir_all(root).unwrap();
    }
}
