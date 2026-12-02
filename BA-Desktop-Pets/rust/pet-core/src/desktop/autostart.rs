use std::{
    env, io,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{
            HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
            RegSetKeyValueW,
        },
    },
    core::{PCWSTR, w},
};

const KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
fn name(preview: bool) -> PCWSTR {
    if preview {
        w!("BA-Desktop-Pets-Rust-Preview")
    } else {
        w!("BA Desktop Pets")
    }
}

fn legacy_name(preview: bool) -> PCWSTR {
    if preview {
        w!("BA-Cafe-Pets-Rust-Preview")
    } else {
        w!("BA Cafe Pets")
    }
}

pub fn available_and_enabled(preview: bool) -> (bool, bool) {
    let mut bytes = 0;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            name(preview),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut bytes),
        )
    };
    (
        result == ERROR_SUCCESS || result == ERROR_FILE_NOT_FOUND,
        result == ERROR_SUCCESS && bytes > 2,
    )
}

pub fn set(data: &Path, enabled: bool, preview: bool) -> io::Result<()> {
    let result = if enabled {
        let program = env::var_os("BA_DESKTOP_PETS_LAUNCHER_PATH")
            .map(PathBuf::from)
            .map_or_else(env::current_exe, Ok)?;
        let command = format!(
            "\"{}\" --data-dir \"{}\"",
            program.display(),
            data.display()
        );
        let buffer = super::platform::wide(&command);
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                KEY,
                name(preview),
                REG_SZ.0,
                Some(buffer.as_ptr().cast()),
                (buffer.len() * 2) as u32,
            )
        }
    } else {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, name(preview)) }
    };
    if result == ERROR_SUCCESS || (!enabled && result == ERROR_FILE_NOT_FOUND) {
        let legacy = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, legacy_name(preview)) };
        if legacy == ERROR_SUCCESS || legacy == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(legacy.0 as i32))
        }
    } else {
        Err(io::Error::from_raw_os_error(result.0 as i32))
    }
}
