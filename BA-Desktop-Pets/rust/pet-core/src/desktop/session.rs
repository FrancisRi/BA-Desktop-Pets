use std::{cell::Cell, ptr};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, WPARAM},
        System::{
            Power::{
                HPOWERNOTIFY, POWERBROADCAST_SETTING, RegisterPowerSettingNotification,
                UnregisterPowerSettingNotification,
            },
            RemoteDesktop::{
                NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
                WTSUnRegisterSessionNotification,
            },
        },
        UI::WindowsAndMessaging::{
            DEVICE_NOTIFY_WINDOW_HANDLE, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND,
            PBT_APMSUSPEND, PBT_POWERSETTINGCHANGE, WM_POWERBROADCAST, WM_WTSSESSION_CHANGE,
            WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
        },
    },
    core::GUID,
};

const DISPLAY_STATE: GUID = GUID::from_u128(0x6fe69556_704a_47a0_8f24_c28d936fda47);

#[derive(Clone, Copy, Default)]
struct State {
    suspended: bool,
    locked: bool,
    display_off: bool,
}

thread_local! { static STATE: Cell<State> = Cell::new(State::default()); }

pub struct Session {
    owner: HWND,
    power: Option<HPOWERNOTIFY>,
    wts: bool,
}

impl Session {
    pub fn new(owner: HWND) -> Self {
        let wts = unsafe { WTSRegisterSessionNotification(owner, NOTIFY_FOR_THIS_SESSION) }.is_ok();
        let power = unsafe {
            RegisterPowerSettingNotification(
                HANDLE(owner.0),
                &DISPLAY_STATE,
                DEVICE_NOTIFY_WINDOW_HANDLE,
            )
        }
        .ok();
        Self { owner, wts, power }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            if self.wts {
                let _ = WTSUnRegisterSessionNotification(self.owner);
            }
            if let Some(power) = self.power {
                let _ = UnregisterPowerSettingNotification(power);
            }
        }
    }
}

pub fn paused() -> bool {
    STATE.with(|state| {
        let state = state.get();
        state.suspended || state.locked || state.display_off
    })
}

pub fn record(message: u32, kind: WPARAM, detail: LPARAM) {
    STATE.with(|cell| {
        let mut state = cell.get();
        match (message, kind.0 as u32) {
            (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK) => state.locked = true,
            (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK) => state.locked = false,
            (WM_POWERBROADCAST, PBT_APMSUSPEND) => state.suspended = true,
            (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) => {
                state.suspended = false
            }
            (WM_POWERBROADCAST, PBT_POWERSETTINGCHANGE) if detail.0 != 0 => {
                let setting = unsafe { &*(detail.0 as *const POWERBROADCAST_SETTING) };
                if setting.PowerSetting == DISPLAY_STATE && setting.DataLength == 4 {
                    state.display_off =
                        unsafe { ptr::addr_of!(setting.Data).cast::<u32>().read_unaligned() } == 0;
                }
            }
            _ => {}
        }
        cell.set(state);
    });
}
