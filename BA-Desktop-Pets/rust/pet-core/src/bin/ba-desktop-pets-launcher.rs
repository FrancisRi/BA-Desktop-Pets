#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use windows::{
        Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
        core::{PCWSTR, w},
    };
    let quiet = std::env::args_os()
        .filter_map(|arg| arg.into_string().ok())
        .any(|arg| {
            matches!(
                arg.as_str(),
                "--prepare-only" | "--notify" | "--codex-notify" | "--codex-hook" | "--agent-hook"
            )
        });
    let status = match launch::run() {
        Ok(code) => code,
        Err(error) => {
            if !quiet {
                let text: Vec<_> = error.to_string().encode_utf16().chain([0]).collect();
                unsafe {
                    MessageBoxW(
                        None,
                        PCWSTR(text.as_ptr()),
                        w!("BA Desktop Pets 启动失败"),
                        MB_ICONERROR | MB_OK,
                    );
                }
            }
            1
        }
    };
    std::process::ExitCode::from(u8::try_from(status).unwrap_or(1))
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("The self-extracting launcher requires Windows.");
    std::process::ExitCode::FAILURE
}

#[cfg(windows)]
#[path = "launcher/progress.rs"]
mod progress;

#[cfg(windows)]
mod launch {
    use super::progress::Progress;
    use std::{
        env,
        ffi::{OsStr, OsString, c_void},
        fs::{self, File},
        io::{self, Read, Seek, SeekFrom, Write},
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            fs::OpenOptionsExt,
            process::CommandExt,
        },
        path::{Component, Path, PathBuf},
        process::{Command, Stdio},
        ptr,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };
    use windows::{
        Win32::{Devices::DeviceAndDriverInstallation::*, Security::Cryptography::*},
        core::PCWSTR,
    };

    const FOOTER: usize = 64;
    const CORE: &str = "BA Desktop Pets.exe";

    struct Payload {
        start: u64,
        bytes: u64,
        expanded: u64,
        digest: [u8; 32],
    }

    impl Payload {
        fn read(file: &mut File) -> io::Result<Self> {
            let size = file.metadata()?.len();
            let mut footer = [0; FOOTER];
            file.seek(SeekFrom::End(-(FOOTER as i64)))?;
            file.read_exact(&mut footer)?;
            let integer =
                |offset| u64::from_le_bytes(footer[offset..offset + 8].try_into().unwrap());
            let payload = Self {
                start: integer(8),
                bytes: integer(16),
                expanded: integer(24),
                digest: footer[32..].try_into().unwrap(),
            };
            if &footer[..8] != b"BAPET01\0"
                || payload.start == 0
                || payload.bytes == 0
                || payload.expanded == 0
                || payload
                    .start
                    .checked_add(payload.bytes)
                    .and_then(|n| n.checked_add(FOOTER as u64))
                    != Some(size)
            {
                return Err(invalid("发行包的资源清单不完整"));
            }
            Ok(payload)
        }

        fn verify_and_copy(
            &self,
            file: &mut File,
            cabinet: &Path,
            progress: &Progress,
        ) -> io::Result<()> {
            let sha = Sha256::new()?;
            let mut output = File::create_new(cabinet)?;
            file.seek(SeekFrom::Start(self.start))?;
            let mut buffer = vec![0; 1024 * 1024];
            let mut remaining = self.bytes;
            while remaining > 0 {
                let size = remaining.min(buffer.len() as u64) as usize;
                let chunk = &mut buffer[..size];
                file.read_exact(chunk)?;
                unsafe {
                    BCryptHashData(sha.hash, chunk, 0)
                        .ok()
                        .map_err(io::Error::other)?;
                }
                output.write_all(chunk)?;
                remaining -= size as u64;
                progress.check(self.bytes - remaining, self.bytes, 0, 25)?;
            }
            let mut digest = [0; 32];
            unsafe {
                BCryptFinishHash(sha.hash, &mut digest, 0)
                    .ok()
                    .map_err(io::Error::other)?;
            }
            if digest != self.digest {
                return Err(invalid("离线资源的 SHA-256 校验失败"));
            }
            output.sync_all()
        }
    }

    struct Sha256 {
        algorithm: BCRYPT_ALG_HANDLE,
        hash: BCRYPT_HASH_HANDLE,
    }

    impl Sha256 {
        fn new() -> io::Result<Self> {
            let mut sha = Self {
                algorithm: BCRYPT_ALG_HANDLE::default(),
                hash: BCRYPT_HASH_HANDLE::default(),
            };
            unsafe {
                BCryptOpenAlgorithmProvider(
                    &mut sha.algorithm,
                    BCRYPT_SHA256_ALGORITHM,
                    None,
                    BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
                )
                .ok()
                .map_err(io::Error::other)?;
                BCryptCreateHash(sha.algorithm, &mut sha.hash, None, None, 0)
                    .ok()
                    .map_err(io::Error::other)?;
            }
            Ok(sha)
        }
    }

    impl Drop for Sha256 {
        fn drop(&mut self) {
            unsafe {
                if !self.hash.is_invalid() {
                    let _ = BCryptDestroyHash(self.hash);
                }
                if !self.algorithm.is_invalid() {
                    let _ = BCryptCloseAlgorithmProvider(self.algorithm, 0);
                }
            }
        }
    }

    struct Cabinet {
        root: PathBuf,
        remaining: u64,
        error: Option<io::Error>,
        progress: Progress,
        expanded: u64,
    }

    impl Cabinet {
        fn unpack(
            path: &Path,
            staging: PathBuf,
            expected: u64,
            progress: Progress,
        ) -> io::Result<Progress> {
            let mut context = Self {
                root: staging,
                remaining: expected,
                error: None,
                progress,
                expanded: expected,
            };
            let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
            let extracted = unsafe {
                SetupIterateCabinetW(
                    PCWSTR(path.as_ptr()),
                    None,
                    Some(cabinet_callback),
                    ptr::from_mut(&mut context).cast(),
                )
            };
            if let Some(error) = context.error {
                return Err(error);
            }
            extracted.map_err(io::Error::other)?;
            if context.remaining != 0 {
                return Err(invalid("解压文件大小与发行包不符"));
            }
            Ok(context.progress)
        }

        fn begin_entry(&mut self, entry: &mut FILE_IN_CABINET_INFO_W) -> io::Result<()> {
            self.progress
                .check(self.expanded - self.remaining, self.expanded, 25, 75)?;
            let name = OsString::from_wide(unsafe { entry.NameInCabinet.as_wide() });
            let name = Path::new(&name);
            if name.as_os_str().is_empty()
                || name.components().any(|part| match part {
                    Component::Normal(s) => s.encode_wide().any(|ch| ch == b':' as u16),
                    _ => true,
                })
                || name == OsStr::new(".ready")
            {
                return Err(invalid("离线包包含无效的文件路径"));
            }
            let output = self.root.join(name);
            let target: Vec<_> = output.as_os_str().encode_wide().chain([0]).collect();
            if target.len() > entry.FullTargetName.len() {
                return Err(invalid("解压路径较长，请使用更短的应用资料目录"));
            }
            self.remaining = self
                .remaining
                .checked_sub(entry.FileSize.into())
                .ok_or_else(|| invalid("解压数据大于声明的大小"))?;
            fs::create_dir_all(output.parent().expect("a cabinet target has a parent"))?;
            entry.FullTargetName[..target.len()].copy_from_slice(&target);
            Ok(())
        }
    }

    unsafe extern "system" fn cabinet_callback(
        state: *const c_void,
        event: u32,
        arg: usize,
        _: usize,
    ) -> u32 {
        // SetupIterateCabinetW invokes this callback synchronously with the context above.
        let cabinet = unsafe { &mut *state.cast_mut().cast::<Cabinet>() };
        match event {
            SPFILENOTIFY_FILEINCABINET => {
                let entry = unsafe { &mut *(arg as *mut FILE_IN_CABINET_INFO_W) };
                match cabinet.begin_entry(entry) {
                    Ok(()) => FILEOP_DOIT,
                    Err(error) => {
                        cabinet.error = Some(error);
                        FILEOP_ABORT
                    }
                }
            }
            SPFILENOTIFY_FILEEXTRACTED => {
                let entry = unsafe { &*(arg as *const FILEPATHS_W) };
                entry.Win32Error
            }
            SPFILENOTIFY_NEEDNEWCABINET => {
                cabinet.error = Some(invalid("离线资源必须使用单个 CAB 文件"));
                1223
            }
            _ => 0,
        }
    }

    fn invalid(text: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, text)
    }

    fn scratch(parent: &Path) -> io::Result<PathBuf> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = parent.join(format!("unpack-{}-{nonce:x}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(path)
    }

    fn lock(path: &Path) -> io::Result<File> {
        let start = Instant::now();
        loop {
            match fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(path)
            {
                Err(error)
                    if error.raw_os_error() == Some(32)
                        && start.elapsed() < Duration::from_secs(30) =>
                {
                    std::thread::sleep(Duration::from_millis(100));
                }
                result => return result,
            }
        }
    }

    fn ready(cache: &Path, checksum: &str) -> bool {
        if !fs::read_to_string(cache.join(".ready")).is_ok_and(|text| text.trim() == checksum) {
            return false;
        }
        let Ok(bytes) = fs::read(cache.join("release.json")) else {
            return false;
        };
        let Ok(release) = serde_json::from_slice::<serde_json::Value>(
            bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
        ) else {
            return false;
        };
        let Some(name) = release["defaultModel"].as_str() else {
            return false;
        };
        let mut file = PathBuf::from(name);
        if name.contains(':') || file.file_name() != Some(OsStr::new(name)) {
            return false;
        }
        if file.extension().is_none() {
            file.set_extension("glb");
        }
        if !file
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("glb"))
        {
            return false;
        }
        let model = format!("model/{}", file.display());
        let Some(files) = release["files"].as_array() else {
            return false;
        };
        let required = [CORE, "winui/BaDesktopPets.Settings.exe", model.as_str()];
        if !required
            .iter()
            .all(|path| files.iter().any(|entry| entry["path"] == *path))
        {
            return false;
        }
        files.iter().all(|entry| {
            let Some(path) = entry["path"].as_str() else {
                return false;
            };
            let runtime = path.strip_prefix("winui/").is_some_and(|name| {
                !name.contains(['/', '\\', ':']) && !matches!(name, "." | "..")
            });
            if !runtime && !required.contains(&path) {
                return true;
            }
            entry["size"].as_u64().is_some_and(|size| {
                fs::metadata(cache.join(path))
                    .is_ok_and(|file| file.is_file() && file.len() == size)
            })
        })
    }

    fn prepare(
        directory: &Path,
        file: &mut File,
        payload: &Payload,
        interactive: bool,
    ) -> io::Result<PathBuf> {
        fs::create_dir_all(directory)?;
        let digest: String = payload
            .digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let cache = directory.join(&digest[..32]);
        let _lock = lock(&cache.with_extension("lock"))?;
        if !ready(&cache, &digest) {
            let work = scratch(directory)?;
            let result = (|| {
                let progress = if interactive {
                    Progress::show()
                } else {
                    Progress::default()
                };
                let files = work.join("files");
                fs::create_dir(&files)?;
                let cabinet = work.join("payload.cab");
                payload.verify_and_copy(file, &cabinet, &progress)?;
                progress.extracting();
                let progress =
                    Cabinet::unpack(&cabinet, files.clone(), payload.expanded, progress)?;
                progress.check(1, 1, 25, 75)?;
                fs::write(files.join(".ready"), &digest)?;
                if !ready(&files, &digest) {
                    return Err(invalid("离线包缺少桌宠、默认模型或设置程序"));
                }
                if cache.exists() {
                    let recovered = directory.join(format!(
                        "{}.previous",
                        work.file_name().unwrap_or_default().to_string_lossy()
                    ));
                    fs::rename(&cache, &recovered)?;
                    if let Err(error) = fs::rename(files, &cache) {
                        let _ = fs::rename(recovered, &cache);
                        return Err(error);
                    }
                    let _ = fs::rename(recovered, work.join("previous"));
                    return Ok(());
                }
                fs::rename(files, &cache)
            })();
            // `work` is the staging directory created for this extraction.
            let _ = fs::remove_dir_all(work);
            result?;
        }
        Ok(cache)
    }

    pub fn run() -> io::Result<i32> {
        let self_path = env::current_exe()?;
        let explicit_home = env::var_os("BA_DESKTOP_PETS_HOME");
        let home = explicit_home
            .clone()
            .map(PathBuf::from)
            .or_else(|| {
                env::var_os("LOCALAPPDATA")
                    .map(|p| PathBuf::from(p).join(ba_desktop_pets_core::upgrade::HOME_DIRECTORY))
            })
            .filter(|path| path.is_absolute())
            .ok_or_else(|| invalid("无法确定资料目录"))?;
        let args: Vec<_> = env::args_os().skip(1).collect();
        let only_prepare = args.iter().any(|arg| arg == "--prepare-only");
        let hook = args.iter().filter_map(|arg| arg.to_str()).any(|arg| {
            matches!(
                arg,
                "--notify" | "--codex-notify" | "--codex-hook" | "--agent-hook"
            )
        });
        let mut executable = File::open(&self_path)?;
        let payload = Payload::read(&mut executable)?;
        let cache = match prepare(
            &home.join("app"),
            &mut executable,
            &payload,
            !hook && !only_prepare,
        ) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Ok(0),
            result => result?,
        };
        if only_prepare {
            return Ok(0);
        }
        let _running = if hook {
            None
        } else {
            match fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(home.join("launch.lock"))
            {
                Err(error) if error.raw_os_error() == Some(32) => return Ok(0),
                result => Some(result?),
            }
        };
        if !hook
            && explicit_home.is_none()
            && let Some(parent) = env::var_os("LOCALAPPDATA")
        {
            let legacy =
                PathBuf::from(parent).join(ba_desktop_pets_core::upgrade::LEGACY_HOME_DIRECTORY);
            ba_desktop_pets_core::upgrade::migrate_data(&legacy, &home)?;
        }
        let data = home.join("data");
        let mut command = Command::new(cache.join(CORE));
        command
            .args(&args)
            .env("BA_DESKTOP_PETS_DATA_DIR", data)
            .env("BA_DESKTOP_PETS_PROGRAM_DIR", &home)
            .env("BA_DESKTOP_PETS_LAUNCHER_PATH", &self_path)
            .creation_flags(0x08000000);
        if !hook {
            command.stdin(Stdio::null());
        }
        Ok(command.status()?.code().unwrap_or(1))
    }
}
