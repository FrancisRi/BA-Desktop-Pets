use std::io;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::{COLOR_WINDOW, GetSysColorBrush, UpdateWindow},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{
                ICC_PROGRESS_CLASS, INITCOMMONCONTROLSEX, InitCommonControlsEx, PBM_SETPOS,
                PROGRESS_CLASSW,
            },
            HiDpi::GetDpiForSystem,
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

#[derive(Default)]
pub struct Progress {
    window: HWND,
    label: HWND,
    bar: HWND,
}

const CLASS: PCWSTR = w!("BaDesktopPetsPackageProgress");

unsafe extern "system" fn procedure(window: HWND, msg: u32, key: WPARAM, data: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        unsafe {
            let _ = ShowWindow(window, SW_HIDE);
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(window, msg, key, data) }
}

impl Progress {
    pub fn show() -> Self {
        unsafe {
            let Ok(module) = GetModuleHandleW(None) else {
                return Self::default();
            };
            let instance = module.into();
            RegisterClassW(&WNDCLASSW {
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                lpszClassName: CLASS,
                lpfnWndProc: Some(procedure),
                ..Default::default()
            });
            let controls = INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_PROGRESS_CLASS,
            };
            let _ = InitCommonControlsEx(&controls);
            let dpi = GetDpiForSystem().max(96) as i32;
            let px = |value| value * dpi / 96;
            let width = px(480);
            let height = px(132);
            let Ok(window) = CreateWindowExW(
                WS_EX_APPWINDOW,
                CLASS,
                w!("BA Desktop Pets"),
                WS_CAPTION | WS_SYSMENU,
                (GetSystemMetrics(SM_CXSCREEN) - width) / 2,
                (GetSystemMetrics(SM_CYSCREEN) - height) / 2,
                width,
                height,
                None,
                None,
                Some(instance),
                None,
            ) else {
                return Self::default();
            };
            let control = |class, text, y, height| {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    class,
                    text,
                    WS_CHILD | WS_VISIBLE,
                    px(20),
                    px(y),
                    px(424),
                    px(height),
                    Some(window),
                    None,
                    Some(instance),
                    None,
                )
                .unwrap_or_default()
            };
            let label = control(w!("STATIC"), w!("首次启动，正在校验离线资源…"), 18, 26);
            let bar = control(PROGRESS_CLASSW, PCWSTR::null(), 55, 18);
            let _ = ShowWindow(window, SW_SHOWNORMAL);
            let _ = UpdateWindow(window);
            Self { window, label, bar }
        }
    }

    pub fn extracting(&self) {
        if !self.label.is_invalid() {
            unsafe {
                let _ = SetWindowTextW(self.label, w!("首次启动，正在解压桌宠文件…"));
            }
        }
    }

    pub fn check(&self, finished: u64, total: u64, base: usize, span: usize) -> io::Result<()> {
        if self.window.is_invalid() {
            return Ok(());
        }
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            if !IsWindowVisible(self.window).as_bool() {
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            if !self.bar.is_invalid() {
                let position =
                    base + (finished.saturating_mul(span as u64) / total.max(1)) as usize;
                SendMessageW(self.bar, PBM_SETPOS, Some(WPARAM(position)), None);
            }
        }
        Ok(())
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if !self.window.is_invalid() {
            unsafe {
                let _ = DestroyWindow(self.window);
            }
        }
    }
}
