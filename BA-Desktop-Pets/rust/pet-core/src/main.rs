#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod desktop;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    match desktop::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            if !std::env::args_os()
                .filter_map(|arg| arg.into_string().ok())
                .any(|arg| {
                    matches!(
                        arg.as_str(),
                        "--notify" | "--codex-notify" | "--codex-hook" | "--agent-hook"
                    )
                })
            {
                desktop::report(&error.to_string());
            }
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("The desktop application requires Windows.");
    std::process::ExitCode::FAILURE
}
