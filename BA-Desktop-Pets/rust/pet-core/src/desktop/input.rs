use std::{cell::Cell, mem::size_of, ptr};
use windows::Win32::{
    Foundation::{HWND, LPARAM},
    UI::Input::{
        GetRawInputData, HRAWINPUT,
        KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT},
        RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK, RIDEV_REMOVE,
        RIM_TYPEKEYBOARD, RIM_TYPEMOUSE, RegisterRawInputDevices,
    },
};

#[derive(Clone, Copy, Default)]
pub struct Input {
    pub key: bool,
    pub reload: bool,
    pub released: bool,
}

thread_local! {
    static INPUT: Cell<Input> = Cell::new(Input::default());
}

pub fn configure(window: HWND, enabled: bool) -> bool {
    let flags = if enabled {
        RIDEV_INPUTSINK
    } else {
        RIDEV_REMOVE
    };
    let target = if enabled { window } else { HWND::default() };
    let devices = [2, 6].map(|usage| RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: usage,
        dwFlags: flags,
        hwndTarget: target,
    });
    INPUT.with(|state| state.set(Input::default()));
    unsafe { RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32).is_ok() }
}

pub fn take() -> Input {
    INPUT.with(Cell::take)
}

pub fn record(argument: LPARAM) {
    let mut raw = RAWINPUT::default();
    let mut len = size_of::<RAWINPUT>() as u32;
    let written = unsafe {
        GetRawInputData(
            HRAWINPUT(argument.0 as *mut _),
            RID_INPUT,
            Some(ptr::from_mut(&mut raw).cast()),
            &mut len,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if written == u32::MAX || written <= size_of::<RAWINPUTHEADER>() as u32 {
        return;
    }
    INPUT.with(|state| {
        let mut current = state.get();
        if raw.header.dwType == RIM_TYPEKEYBOARD.0 {
            let key = unsafe { raw.data.keyboard };
            if key.Flags & 1 == 0 && key.VKey != 0xff {
                current.key = true;
                current.reload |= matches!(key.VKey, 0x0d | 0xbe | 0x6e | 0xba)
                    || (key.VKey == 0xbf && unsafe { GetAsyncKeyState(VK_SHIFT.0 as i32) } < 0);
            }
        } else if raw.header.dwType == RIM_TYPEMOUSE.0 {
            current.released |=
                unsafe { raw.data.mouse.Anonymous.Anonymous.usButtonFlags } & 2 != 0;
        }
        state.set(current);
    });
}
