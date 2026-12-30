use super::{frame::SurfaceCrop, notifications::Notice};
use glam::Vec2;
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ffi::c_void,
    mem::size_of,
    ptr, slice,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{
            COLORREF, CloseHandle, GlobalFree, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE,
            WAIT_FAILED, WAIT_OBJECT_0, WPARAM,
        },
        Graphics::{
            Dwm::{
                DWM_TIMING_INFO, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmFlush,
                DwmGetCompositionTimingInfo, DwmGetWindowAttribute,
            },
            Gdi::{
                AC_SRC_ALPHA, ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
                BitBlt, CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW,
                DEFAULT_CHARSET, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE,
                DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, EnumDisplayMonitors, GdiFlush,
                GetDC, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST,
                MONITORINFO, MonitorFromPoint, OUT_DEFAULT_PRECIS, ReleaseDC, SRCCOPY,
                SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
            },
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize,
            },
            DataExchange::{
                COPYDATASTRUCT, CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
            },
            LibraryLoader::GetModuleHandleW,
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            SystemInformation::GetTickCount,
            Threading::{
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, SetWaitableTimer,
                TIMER_ALL_ACCESS,
            },
        },
        UI::{
            Controls::Dialogs::{
                GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST,
                OFN_NOCHANGEDIR, OPENFILENAMEW,
            },
            HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetDpiForWindow,
                MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
            },
            Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
            Shell::{
                FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOS_FORCEFILESYSTEM,
                FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, NIF_ICON,
                NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
                NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, SHFILEOPSTRUCTW,
                SHFileOperationW, SIGDN_FILESYSPATH, Shell_NotifyIconW,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, PCWSTR, PWSTR, w},
};

use ba_desktop_pets_core::WorkArea;

pub const UI_COMMAND: u32 = WM_APP + 1;
pub const TRAY_EVENT: u32 = WM_APP + 2;
pub const EXPLORER_RESTART: u32 = WM_APP + 3;
const NOTICE_ID: usize = 0x4241_5253;
pub const NOTICE_LIMIT: usize = 16 * 1024;

pub struct Event {
    pub window: HWND,
    pub code: u32,
    pub data: usize,
    pub detail: isize,
}

thread_local! {
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    static NOTICES: RefCell<VecDeque<Notice>> = const { RefCell::new(VecDeque::new()) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

#[cfg(test)]
pub(super) fn test_desktop() -> std::sync::MutexGuard<'static, ()> {
    static CLASS: std::sync::Once = std::sync::Once::new();
    static DESKTOP: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = DESKTOP.lock().unwrap();
    CLASS.call_once(|| register().unwrap());
    guard
}

pub fn register() -> windows::core::Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let module = GetModuleHandleW(None)?;
        let info = WNDCLASSW {
            hInstance: module.into(),
            lpszClassName: w!("BaDesktopPetsWindow"),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(Some(module.into()), PCWSTR(101 as *const u16))?,
            lpfnWndProc: Some(window_proc),
            ..Default::default()
        };
        if RegisterClassW(&info) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        TASKBAR_CREATED.with(|event| event.set(RegisterWindowMessageW(w!("TaskbarCreated"))));
    }
    Ok(())
}

pub fn new_window(title: &str) -> windows::core::Result<HWND> {
    window_with_style(title, WS_EX_LAYERED)
}

fn window_with_style(title: &str, style: WINDOW_EX_STYLE) -> windows::core::Result<HWND> {
    let title = wide(title);
    unsafe {
        CreateWindowExW(
            style | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("BaDesktopPetsWindow"),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(GetModuleHandleW(None)?.into()),
            None,
        )
    }
}

pub struct FrameTimer {
    window: HWND,
    high_resolution: Option<PresentationTimer>,
    idle: Cell<bool>,
}

#[derive(Clone, Copy)]
struct RefreshCadence {
    phase: i64,
    interval: i64,
}

impl RefreshCadence {
    fn new(frequency: i64, refresh_ticks: i64, vblank: i64) -> Self {
        // Use a whole number of refreshes per frame, aiming for at least 60 FPS.
        // The tolerance accommodates nominal rates such as 119.88 Hz.
        let refreshes = (frequency * 2 / (refresh_ticks * 119)).max(1);
        Self {
            phase: vblank + refresh_ticks / 3,
            interval: refresh_ticks * refreshes,
        }
    }

    fn next(self, now: i64) -> i64 {
        now + self.interval - (now - self.phase).rem_euclid(self.interval)
    }
}

#[cfg(test)]
mod frame_timer_tests {
    use super::RefreshCadence;

    #[test]
    fn presentation_keeps_a_fixed_refresh_phase_after_a_late_frame() {
        for (refresh, expected) in [(60, 60), (120, 60), (144, 72), (165, 82), (240, 60)] {
            let clock = refresh * 10_000;
            let cadence = RefreshCadence::new(clock, 10_000, 50_000);
            assert_eq!(clock / cadence.interval, expected);
            let first = cadence.next(50_000);
            assert_eq!(cadence.next(first + 321), first + cadence.interval);
            assert_eq!(
                cadence.next(first + cadence.interval + 41),
                first + 2 * cadence.interval
            );
        }
    }
}

struct PresentationTimer {
    handle: HANDLE,
    frequency: i64,
    cadence: Cell<RefreshCadence>,
    deadline: Cell<i64>,
}

impl PresentationTimer {
    fn schedule(&self, resync: bool, idle: bool) -> windows::core::Result<()> {
        let mut now = 0;
        unsafe { QueryPerformanceCounter(&mut now)? };
        if resync {
            let mut timing = DWM_TIMING_INFO {
                cbSize: size_of::<DWM_TIMING_INFO>() as u32,
                ..Default::default()
            };
            let cadence = if unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut timing) }
                .is_ok()
                && (0 < timing.qpcRefreshPeriod && timing.qpcRefreshPeriod <= self.frequency as u64)
                && timing.qpcVBlank != 0
            {
                RefreshCadence::new(
                    self.frequency,
                    timing.qpcRefreshPeriod as i64,
                    timing.qpcVBlank as i64,
                )
            } else {
                RefreshCadence {
                    phase: now,
                    interval: self.frequency / 60,
                }
            };
            self.cadence.set(cadence);
        }
        let after = if resync {
            now
        } else {
            now.max(self.deadline.get())
        };
        let deadline = if idle {
            now + self.frequency / 10
        } else {
            self.cadence.get().next(after)
        };
        self.deadline.set(deadline);
        let due = -((deadline - now) * 10_000_000 / self.frequency).max(1);
        unsafe { SetWaitableTimer(self.handle, &due, 0, None, None, false) }
    }
}

impl FrameTimer {
    pub fn start(window: HWND) -> windows::core::Result<Self> {
        let mut frequency = 0;
        if unsafe { QueryPerformanceFrequency(&mut frequency) }.is_ok()
            && let Ok(handle) = unsafe {
                CreateWaitableTimerExW(
                    None,
                    None,
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS.0,
                )
            }
        {
            let timer = PresentationTimer {
                handle,
                frequency,
                cadence: Cell::new(RefreshCadence {
                    phase: 0,
                    interval: frequency / 60,
                }),
                deadline: Cell::new(0),
            };
            if timer.schedule(true, false).is_ok() {
                return Ok(Self {
                    window,
                    high_resolution: Some(timer),
                    idle: Cell::new(false),
                });
            }
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
        if unsafe { SetTimer(Some(window), 1, 16, None) } == 0 {
            return Err(windows::core::Error::from_thread());
        }
        Ok(Self {
            window,
            high_resolution: None,
            idle: Cell::new(false),
        })
    }

    // No models are being presented. Keep the message queue live and
    // poll background work at 10 Hz until a model is activated again.
    pub fn set_idle(&self, idle: bool) -> windows::core::Result<()> {
        if self.idle.replace(idle) == idle {
            return Ok(());
        }
        if let Some(timer) = &self.high_resolution {
            timer.schedule(true, idle)?;
        } else if unsafe { SetTimer(Some(self.window), 1, if idle { 100 } else { 16 }, None) } == 0
        {
            return Err(windows::core::Error::from_thread());
        }
        Ok(())
    }

    pub fn resync(&self) -> windows::core::Result<()> {
        self.high_resolution
            .as_ref()
            .map_or(Ok(()), |timer| timer.schedule(true, self.idle.get()))
    }
}

impl Drop for FrameTimer {
    fn drop(&mut self) {
        if let Some(timer) = &self.high_resolution {
            unsafe {
                let _ = CloseHandle(timer.handle);
            }
        }
    }
}

pub fn events(timer: &FrameTimer) -> windows::core::Result<Option<Vec<Event>>> {
    let mut message = MSG::default();
    unsafe {
        if let Some(timing) = &timer.high_resolution {
            match MsgWaitForMultipleObjectsEx(
                Some(&[timing.handle]),
                u32::MAX,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            ) {
                WAIT_FAILED => return Err(windows::core::Error::from_thread()),
                WAIT_OBJECT_0 => {
                    timing.schedule(false, timer.idle.get())?;
                    return Ok(Some(vec![Event {
                        window: timer.window,
                        code: WM_TIMER,
                        data: 0,
                        detail: 0,
                    }]));
                }
                _ => {}
            }
            for _ in 0..96 {
                if !PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    break;
                }
                if message.message == WM_QUIT {
                    return Ok(None);
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        } else {
            match GetMessageW(&mut message, None, 0, 0).0 {
                -1 => return Err(windows::core::Error::from_thread()),
                0 => return Ok(None),
                _ => {}
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(Some(
        EVENTS.with(|events| std::mem::take(&mut *events.borrow_mut())),
    ))
}

extern "system" fn window_proc(window: HWND, code: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match code {
        WM_INPUT => {
            super::input::record(lparam);
            unsafe { DefWindowProcW(window, code, wparam, lparam) }
        }
        WM_POWERBROADCAST | WM_WTSSESSION_CHANGE => {
            super::session::record(code, wparam, lparam);
            LRESULT(1)
        }
        WM_COPYDATA => receive_notice(lparam),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN
        | WM_MBUTTONUP | WM_MOUSEMOVE | WM_MOUSEWHEEL | WM_CAPTURECHANGED | WM_CANCELMODE
        | WM_TIMER | WM_CLOSE | WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_DPICHANGED
        | UI_COMMAND | TRAY_EVENT => {
            EVENTS.with(|events| {
                events.borrow_mut().push(Event {
                    window,
                    code,
                    data: wparam.0,
                    detail: lparam.0,
                })
            });
            LRESULT(0)
        }
        code if code != 0 && TASKBAR_CREATED.with(|event| event.get()) == code => {
            EVENTS.with(|events| {
                events.borrow_mut().push(Event {
                    window,
                    code: EXPLORER_RESTART,
                    data: 0,
                    detail: 0,
                })
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(window, code, wparam, lparam) },
    }
}

fn receive_notice(argument: LPARAM) -> LRESULT {
    if argument.0 == 0 {
        return LRESULT(0);
    }
    // The Win32 sender's buffer remains valid until this window procedure returns.
    let packet = unsafe { &*(argument.0 as *const COPYDATASTRUCT) };
    let length = packet.cbData as usize;
    if packet.dwData != NOTICE_ID
        || packet.lpData.is_null()
        || !(1..=NOTICE_LIMIT).contains(&length)
    {
        return LRESULT(0);
    }
    let bytes = unsafe { slice::from_raw_parts(packet.lpData.cast::<u8>(), length) };
    let Some(notice) = Notice::parse(bytes) else {
        return LRESULT(0);
    };
    NOTICES.with(|notices| LRESULT(notice.enqueue(&mut notices.borrow_mut()) as isize))
}

pub fn take_notices() -> VecDeque<Notice> {
    NOTICES.with(|notices| std::mem::take(&mut *notices.borrow_mut()))
}

pub fn send_notice(title: &str, bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.len() > NOTICE_LIMIT {
        return false;
    }
    let title = wide(title);
    unsafe {
        let Ok(window) = FindWindowW(w!("BaDesktopPetsWindow"), PCWSTR(title.as_ptr())) else {
            return false;
        };
        let packet = COPYDATASTRUCT {
            dwData: NOTICE_ID,
            cbData: bytes.len() as u32,
            lpData: bytes.as_ptr().cast_mut().cast(),
        };
        let mut accepted = 0;
        SendMessageTimeoutW(
            window,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(ptr::from_ref(&packet) as isize),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            1500,
            Some(&mut accepted),
        )
        .0 != 0
            && accepted == 1
    }
}

pub fn cursor() -> Vec2 {
    let mut position = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut position);
    }
    Vec2::new(position.x as f32, position.y as f32)
}

pub fn finish_frame() {
    // Complete the layered-window updates together before the next frame.
    unsafe {
        let _ = DwmFlush();
    }
}

pub fn behind_foreground(window: HWND, foreground: HWND) -> bool {
    unsafe {
        if window == foreground
            || !IsWindowVisible(window).as_bool()
            || !IsWindowVisible(foreground).as_bool()
            || GetWindowLongW(foreground, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as i32 != 0
        {
            return false;
        }
        let mut current = window;
        while let Ok(previous) = GetWindow(current, GW_HWNDPREV) {
            if previous == foreground {
                return true;
            }
            current = previous;
        }
        false
    }
}

pub fn input_idle() -> f32 {
    let mut input = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        if GetLastInputInfo(&mut input).as_bool() {
            return GetTickCount().wrapping_sub(input.dwTime) as f32 / 1000.0;
        }
    }
    0.0
}

pub fn work_areas() -> Vec<WorkArea> {
    extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, arg: LPARAM) -> BOOL {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            let areas = &mut *(arg.0 as *mut Vec<WorkArea>);
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                let r = info.rcWork;
                areas.push(WorkArea {
                    min: Vec2::new(r.left as f32, r.top as f32),
                    max: Vec2::new(r.right as f32, r.bottom as f32),
                });
            }
        }
        BOOL(1)
    }
    let mut results = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(ptr::from_mut(&mut results) as isize),
        );
    }
    results
}

pub fn monitor_scale(position: Vec2) -> f32 {
    let point = POINT {
        x: position.x.round() as i32,
        y: position.y.round() as i32,
    };
    let (mut x, mut y) = (96, 96);
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    y as f32 / 96.0
}

pub fn desktop_windows(ignore_pids: &[u32]) -> Vec<(HWND, WorkArea)> {
    struct Windows<'a> {
        ignore_pids: &'a [u32],
        visible: Vec<(HWND, WorkArea)>,
    }
    extern "system" fn collect(window: HWND, arg: LPARAM) -> BOOL {
        unsafe {
            let windows = &mut *(arg.0 as *mut Windows<'_>);
            let mut pid = 0;
            GetWindowThreadProcessId(window, Some(&mut pid));
            let style = GetWindowLongW(window, GWL_EXSTYLE) as u32;
            if windows.ignore_pids.contains(&pid)
                || !IsWindowVisible(window).as_bool()
                || IsIconic(window).as_bool()
                || style & (WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT).0 != 0
                || window == GetShellWindow()
            {
                return BOOL(1);
            }
            let mut class = [0_u16; 64];
            let len = GetClassNameW(window, &mut class).max(0) as usize;
            if matches!(
                String::from_utf16_lossy(&class[..len]).as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return BOOL(1);
            }
            if style & WS_EX_LAYERED.0 != 0 {
                let mut alpha = 255;
                let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
                if GetLayeredWindowAttributes(window, None, Some(&mut alpha), Some(&mut flags))
                    .is_ok()
                    && flags.contains(LWA_ALPHA)
                    && alpha == 0
                {
                    return BOOL(1);
                }
            }
            let mut cloaked = 0_u32;
            let _ = DwmGetWindowAttribute(
                window,
                DWMWA_CLOAKED,
                ptr::from_mut(&mut cloaked).cast(),
                size_of::<u32>() as u32,
            );
            if cloaked != 0 {
                return BOOL(1);
            }
            let mut r = RECT::default();
            let bounds = DwmGetWindowAttribute(
                window,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                ptr::from_mut(&mut r).cast(),
                size_of::<RECT>() as u32,
            );
            if bounds.is_err() && GetWindowRect(window, &mut r).is_err() {
                return BOOL(1);
            }
            if r.right - r.left > 16 && r.bottom - r.top > 16 {
                windows.visible.push((
                    window,
                    WorkArea {
                        min: Vec2::new(r.left as f32, r.top as f32),
                        max: Vec2::new(r.right as f32, r.bottom as f32),
                    },
                ));
            }
            BOOL(1)
        }
    }
    let mut windows = Windows {
        ignore_pids,
        visible: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(ptr::from_mut(&mut windows) as isize));
    }
    windows.visible
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn copy_text(window: HWND, text: &str) -> windows::core::Result<()> {
    let text = wide(text);
    unsafe {
        OpenClipboard(Some(window))?;
        let result = (|| {
            let allocation = GlobalAlloc(GMEM_MOVEABLE, text.len() * size_of::<u16>())?;
            let target = GlobalLock(allocation).cast::<u16>();
            if target.is_null() {
                let error = windows::core::Error::from_thread();
                let _ = GlobalFree(Some(allocation));
                return Err(error);
            }
            ptr::copy_nonoverlapping(text.as_ptr(), target, text.len());
            let _ = GlobalUnlock(allocation);
            let cf_unicode_text = 13;
            let result = EmptyClipboard()
                .and_then(|_| SetClipboardData(cf_unicode_text, Some(HANDLE(allocation.0))));
            if result.is_err() {
                let _ = GlobalFree(Some(allocation));
            }
            result.map(|_| ())
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn choose_models(owner: HWND) -> Vec<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut buffer = vec![0; 32768];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: w!("GLB 模型\0*.glb\0\0"),
        lpstrFile: PWSTR(buffer.as_mut_ptr()),
        nMaxFile: buffer.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER | OFN_ALLOWMULTISELECT,
        ..Default::default()
    };
    if !unsafe { GetOpenFileNameW(&mut dialog) }.as_bool() {
        return Vec::new();
    }
    let mut parts = buffer
        .split(|&ch| ch == 0)
        .take_while(|part| !part.is_empty())
        .map(std::ffi::OsString::from_wide);
    let Some(base) = parts.next().map(std::path::PathBuf::from) else {
        return Vec::new();
    };
    let paths: Vec<_> = parts.map(|file| base.join(file)).collect();
    if paths.is_empty() { vec![base] } else { paths }
}

pub fn choose_folder(owner: HWND) -> windows::core::Result<Option<std::path::PathBuf>> {
    use std::os::windows::ffi::OsStringExt;
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = (|| {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(
                dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST,
            )?;
            dialog.SetTitle(w!("选择模型保存位置"))?;
            if let Err(error) = dialog.Show(Some(owner)) {
                return if error.code().0 == 0x800704c7_u32 as i32 {
                    Ok(None)
                } else {
                    Err(error)
                };
            }
            let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let result = std::ffi::OsString::from_wide(PCWSTR(path.0).as_wide());
            CoTaskMemFree(Some(path.0.cast()));
            Ok(Some(std::path::PathBuf::from(result)))
        })();
        CoUninitialize();
        result
    }
}

pub fn recycle(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let source: Vec<_> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut operation = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(source.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION).0 as u16,
        ..Default::default()
    };
    let code = unsafe { SHFileOperationW(&mut operation) };
    if code != 0 || operation.fAnyOperationsAborted.as_bool() {
        return Err(std::io::Error::other(format!(
            "无法将模型移入回收站 ({code})"
        )));
    }
    Ok(())
}

pub struct Surface {
    pub window: HWND,
    frame: Option<Bitmap>,
    visible: bool,
}

impl Surface {
    pub fn new(title: &str) -> windows::core::Result<Self> {
        Ok(Self {
            window: new_window(title)?,
            frame: None,
            visible: false,
        })
    }

    pub(super) fn composition(title: &str) -> windows::core::Result<Self> {
        Ok(Self {
            window: window_with_style(title, WS_EX_NOREDIRECTIONBITMAP)?,
            frame: None,
            visible: false,
        })
    }

    pub(super) fn visible(&self) -> bool {
        self.visible
    }

    pub(super) fn show_at(
        &mut self,
        at: glam::IVec2,
        size: glam::IVec2,
    ) -> windows::core::Result<()> {
        unsafe {
            let flags = if self.visible {
                SWP_NOZORDER
            } else {
                SWP_SHOWWINDOW
            };
            SetWindowPos(
                self.window,
                Some(HWND_TOPMOST),
                at.x,
                at.y,
                size.x,
                size.y,
                flags | SWP_NOACTIVATE,
            )?;
        }
        self.visible = true;
        Ok(())
    }

    pub fn set_click_through(&self) {
        unsafe {
            SetWindowLongW(
                self.window,
                GWL_EXSTYLE,
                GetWindowLongW(self.window, GWL_EXSTYLE) | WS_EX_TRANSPARENT.0 as i32,
            );
        }
    }

    pub fn scale(&self) -> f32 {
        (unsafe { GetDpiForWindow(self.window) }).max(96) as f32 / 96.0
    }

    pub fn set_title(&self, title: &str) {
        let title = wide(title);
        unsafe {
            let _ = SetWindowTextW(self.window, PCWSTR(title.as_ptr()));
        }
    }

    pub fn hide(&mut self) {
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.window, SW_HIDE);
            }
            self.visible = false;
        }
    }

    pub fn move_to(&self, top_left: Vec2) {
        unsafe {
            let _ = SetWindowPos(
                self.window,
                None,
                top_left.x.round() as i32,
                top_left.y.round() as i32,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    pub fn raise(&self) {
        unsafe {
            let _ = SetWindowPos(
                self.window,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn paint_at(
        &mut self,
        width: u32,
        height: u32,
        top_left: Vec2,
        paint: impl FnOnce(&mut [u8]),
    ) -> windows::core::Result<()> {
        self.paint_layer(width, height, top_left, 255, HWND_TOPMOST, paint)
    }

    pub(super) fn paint_layer(
        &mut self,
        width: u32,
        height: u32,
        top_left: Vec2,
        alpha: u8,
        after: HWND,
        paint: impl FnOnce(&mut [u8]),
    ) -> windows::core::Result<()> {
        self.paint_region(width, height, top_left, alpha, after, |pixels, _| {
            paint(pixels);
            None
        })
    }

    pub(super) fn paint_region(
        &mut self,
        width: u32,
        height: u32,
        top_left: Vec2,
        alpha: u8,
        after: HWND,
        paint: impl FnOnce(&mut [u8], Option<SurfaceCrop>) -> Option<SurfaceCrop>,
    ) -> windows::core::Result<()> {
        if self
            .frame
            .as_ref()
            .is_none_or(|frame| (frame.width, frame.height) != (width, height))
        {
            self.frame = Some(Bitmap::new(width, height)?);
        }
        let frame = self.frame.as_mut().expect("the surface owns a bitmap");
        let pixels = unsafe {
            slice::from_raw_parts_mut(frame.bits.cast(), width as usize * height as usize * 4)
        };
        let previous = frame.content.take().filter(|_| self.visible);
        let current = paint(pixels, previous);
        let destination = POINT {
            x: top_left.x.round() as i32,
            y: top_left.y.round() as i32,
        };
        let size = SIZE {
            cx: width as i32,
            cy: height as i32,
        };
        let blend = BLENDFUNCTION {
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        unsafe {
            // A first frame, resize, re-show or scaled frame needs a full
            // update. A partial update must cover both the old and new image.
            let partial = previous.zip(current).is_some_and(|(old, new)| {
                let start = old.origin.min(new.origin);
                let end = (old.origin + old.size).max(new.origin + new.size);
                let dirty = RECT {
                    left: start.x,
                    top: start.y,
                    right: end.x,
                    bottom: end.y,
                };
                let source = POINT::default();
                let info = UPDATELAYEREDWINDOWINFO {
                    cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                    pptDst: &destination,
                    psize: &size,
                    hdcSrc: frame.context,
                    pptSrc: &source,
                    pblend: &blend,
                    dwFlags: UPDATE_LAYERED_WINDOW_FLAGS(ULW_ALPHA.0 | ULW_EX_NORESIZE.0),
                    prcDirty: &dirty,
                    ..Default::default()
                };
                UpdateLayeredWindowIndirect(self.window, &info).as_bool()
            });
            #[cfg(test)]
            if previous.is_some() && current.is_some() {
                assert!(partial, "dirty window update failed");
            }
            if !partial {
                UpdateLayeredWindow(
                    self.window,
                    None,
                    Some(&destination),
                    Some(&size),
                    Some(frame.context),
                    Some(&POINT::default()),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )?;
            }
            frame.content = current;
            if !self.visible {
                // Apply the actual z-order together with the first visible frame.
                // Raising an empty hidden surface earlier is not enough.
                SetWindowPos(
                    self.window,
                    Some(after),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )?;
            }
        }
        self.visible = true;
        Ok(())
    }
}

pub fn text_mask(
    width: u32,
    height: u32,
    title: &str,
    body: &str,
    scale: f32,
) -> windows::core::Result<Vec<u8>> {
    let surface = Bitmap::new(width, height)?;
    let len = width as usize * height as usize * 4;
    unsafe {
        ptr::write_bytes(surface.bits.cast::<u8>(), 0, len);
        SetBkMode(surface.context, TRANSPARENT);
        SetTextColor(surface.context, COLORREF(0xff_ff_ff));
        let px = |value: f32| (value * scale).round() as i32;
        for (text, y, bottom, size, weight, flags) in [
            (title, px(8.0), px(30.0), px(15.0), 600, DT_SINGLELINE),
            (
                body,
                px(31.0),
                height as i32 - px(7.0),
                px(16.0),
                400,
                DT_WORDBREAK,
            ),
        ] {
            if text.is_empty() {
                continue;
            }
            let font = CreateFontW(
                -size,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                w!("Microsoft YaHei UI"),
            );
            let previous = SelectObject(surface.context, font.into());
            let mut bounds = RECT {
                left: px(12.0),
                top: y,
                right: width as i32 - px(12.0),
                bottom,
            };
            let mut text: Vec<_> = text.encode_utf16().collect();
            DrawTextW(
                surface.context,
                &mut text,
                &mut bounds,
                flags | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            if !previous.is_invalid() {
                SelectObject(surface.context, previous);
            }
            if !font.is_invalid() {
                let _ = DeleteObject(font.into());
            }
        }
        let _ = GdiFlush();
        let pixels = slice::from_raw_parts(surface.bits.cast::<u8>(), len);
        Ok(pixels.chunks_exact(4).map(|pixel| pixel[1]).collect())
    }
}

pub(super) fn desktop_pixels<'a>(
    buffer: &'a mut Option<Bitmap>,
    width: u32,
    height: u32,
    position: Vec2,
) -> windows::core::Result<&'a [[u8; 4]]> {
    if buffer
        .as_ref()
        .is_none_or(|b| (b.width, b.height) != (width, height))
    {
        *buffer = Some(Bitmap::new(width, height)?);
    }
    let image = buffer.as_ref().expect("allocated capture bitmap");
    unsafe {
        let desktop = GetDC(None);
        if desktop.is_invalid() {
            return Err(windows::core::Error::from_thread());
        }
        let result = BitBlt(
            image.context,
            0,
            0,
            width as i32,
            height as i32,
            Some(desktop),
            position.x.round() as i32,
            position.y.round() as i32,
            SRCCOPY,
        );
        ReleaseDC(None, desktop);
        result?;
        let _ = GdiFlush();
        Ok(slice::from_raw_parts(
            image.bits.cast(),
            width as usize * height as usize,
        ))
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.window);
        }
    }
}

pub(super) struct Bitmap {
    content: Option<SurfaceCrop>,
    pub(super) context: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    pub(super) bits: *mut c_void,
    width: u32,
    height: u32,
}

impl Bitmap {
    pub(super) fn new(width: u32, height: u32) -> windows::core::Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let context = CreateCompatibleDC(None);
            if context.is_invalid() {
                return Err(windows::core::Error::from_thread());
            }
            let mut bits = ptr::null_mut();
            let bitmap =
                match CreateDIBSection(Some(context), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                    Ok(bitmap) => bitmap,
                    Err(error) => {
                        let _ = DeleteDC(context);
                        return Err(error);
                    }
                };
            let previous = SelectObject(context, bitmap.into());
            if previous.is_invalid() {
                let error = windows::core::Error::from_thread();
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(context);
                return Err(error);
            }
            Ok(Self {
                content: None,
                context,
                bitmap,
                previous,
                bits,
                width,
                height,
            })
        }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.context, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.context);
        }
    }
}

pub enum TrayCommand {
    Settings,
    Menu,
}

pub struct Tray {
    icon: NOTIFYICONDATAW,
    available: bool,
    version4: bool,
    retry_at: Instant,
}

impl Tray {
    pub fn new(window: HWND) -> windows::core::Result<Self> {
        let module = unsafe { GetModuleHandleW(None)? };
        let mut icon = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: window,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: TRAY_EVENT,
            hIcon: unsafe { LoadIconW(Some(module.into()), PCWSTR(101 as *const u16))? },
            ..Default::default()
        };
        let name = wide("BA Desktop Pets");
        icon.szTip[..name.len()].copy_from_slice(&name);
        let mut tray = Self {
            icon,
            available: false,
            version4: false,
            retry_at: Instant::now(),
        };
        tray.register();
        Ok(tray)
    }

    pub fn available(&self) -> bool {
        self.available
    }

    pub fn retry(&mut self) {
        if !self.available && Instant::now() >= self.retry_at {
            self.register();
        }
    }

    pub fn register(&mut self) {
        unsafe {
            self.available = (self.available
                && Shell_NotifyIconW(NIM_MODIFY, &self.icon).as_bool())
                || Shell_NotifyIconW(NIM_ADD, &self.icon).as_bool();
            self.icon.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            self.version4 =
                self.available && Shell_NotifyIconW(NIM_SETVERSION, &self.icon).as_bool();
        }
        self.retry_at = Instant::now() + Duration::from_secs(5);
    }

    pub fn command(&self, event: &Event) -> Option<TrayCommand> {
        if !self.available || event.window != self.icon.hWnd {
            return None;
        }
        if self.version4 {
            let packed = event.detail as u32;
            if packed >> 16 != self.icon.uID {
                return None;
            }
            return match packed & 0xFFFF {
                WM_CONTEXTMENU => Some(TrayCommand::Menu),
                code if code == NIN_SELECT || code == NIN_SELECT + 1 => Some(TrayCommand::Settings),
                _ => None,
            };
        }
        if event.data != self.icon.uID as usize {
            return None;
        }
        match event.detail as u32 {
            WM_RBUTTONUP => Some(TrayCommand::Menu),
            WM_LBUTTONUP => Some(TrayCommand::Settings),
            _ => None,
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if self.available {
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &self.icon);
            }
        }
    }
}
