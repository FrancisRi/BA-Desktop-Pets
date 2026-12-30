use std::{ffi::CStr, marker::PhantomData, mem::size_of, rc::Rc, sync::OnceLock};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::{
            Gdi::{GetDC, HDC, ReleaseDC},
            OpenGL::{
                ChoosePixelFormat, HGLRC, PFD_DRAW_TO_WINDOW, PFD_SUPPORT_OPENGL, PFD_TYPE_RGBA,
                PIXELFORMATDESCRIPTOR, SetPixelFormat, wglCreateContext, wglDeleteContext,
                wglGetCurrentContext, wglGetProcAddress, wglMakeCurrent,
            },
        },
        System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
        UI::WindowsAndMessaging::{
            CS_OWNDC, CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW,
            WINDOW_EX_STYLE, WNDCLASSW, WS_POPUP,
        },
    },
    core::{PCSTR, w},
};

pub(super) struct WindowContext {
    window: HWND,
    dc: HDC,
    context: HGLRC,
    thread_affine: PhantomData<Rc<()>>,
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

impl WindowContext {
    pub(super) fn new() -> Result<(Self, glow::Context), String> {
        let module = unsafe { GetModuleHandleW(None) }.map_err(|error| error.to_string())?;
        let class_name = w!("BaDesktopPetsOpenGlContext");
        static WINDOW_CLASS: OnceLock<u16> = OnceLock::new();
        if *WINDOW_CLASS.get_or_init(|| unsafe {
            RegisterClassW(&WNDCLASSW {
                style: CS_OWNDC,
                lpfnWndProc: Some(window_proc),
                hInstance: module.into(),
                lpszClassName: class_name,
                ..Default::default()
            })
        }) == 0
        {
            return Err("Cannot register the OpenGL context window".into());
        }
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                class_name,
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(module.into()),
                None,
            )
        }
        .map_err(|error| error.to_string())?;
        let mut owner = Self {
            window,
            dc: unsafe { GetDC(Some(window)) },
            context: HGLRC::default(),
            thread_affine: PhantomData,
        };
        if owner.dc.is_invalid() {
            return Err("Cannot acquire the OpenGL window device context".into());
        }
        let format = PIXELFORMATDESCRIPTOR {
            nSize: size_of::<PIXELFORMATDESCRIPTOR>() as u16,
            nVersion: 1,
            dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL,
            iPixelType: PFD_TYPE_RGBA,
            cColorBits: 32,
            cDepthBits: 24,
            ..Default::default()
        };
        let pixel_format = unsafe { ChoosePixelFormat(owner.dc, &format) };
        if pixel_format == 0 {
            return Err("The display driver did not provide an OpenGL pixel format".into());
        }
        unsafe { SetPixelFormat(owner.dc, pixel_format, &format) }
            .map_err(|error| error.to_string())?;
        owner.context = unsafe { wglCreateContext(owner.dc) }.map_err(|error| error.to_string())?;
        owner.make_current()?;
        let extension =
            valid_address(unsafe { wglGetProcAddress(s(c"wglCreateContextAttribsARB")) });
        if let Some(address) = extension {
            type CreateContext = unsafe extern "system" fn(HDC, HGLRC, *const i32) -> HGLRC;
            let create = unsafe { std::mem::transmute::<usize, CreateContext>(address) };
            // WGL_CONTEXT_MAJOR_VERSION_ARB, MINOR_VERSION_ARB and CORE_PROFILE_BIT_ARB.
            let attributes = [0x2091, 3, 0x2092, 3, 0x9126, 1, 0];
            let modern = unsafe { create(owner.dc, HGLRC::default(), attributes.as_ptr()) };
            if !modern.is_invalid() {
                match unsafe { wglMakeCurrent(owner.dc, modern) } {
                    Ok(()) => {
                        let _ = unsafe { wglDeleteContext(owner.context) };
                        owner.context = modern;
                    }
                    Err(_) => {
                        let _ = unsafe { wglDeleteContext(modern) };
                        owner.make_current()?;
                    }
                }
            }
        }
        let library =
            unsafe { GetModuleHandleW(w!("opengl32.dll")) }.map_err(|error| error.to_string())?;
        let gl = unsafe {
            glow::Context::from_loader_function_cstr(|name| {
                valid_address(wglGetProcAddress(s(name)))
                    .or_else(|| valid_address(GetProcAddress(library, s(name))))
                    .map_or(std::ptr::null(), |address| address as *const _)
            })
        };
        use glow::HasContext;
        let version = gl.version();
        if (version.major, version.minor) < (3, 3) {
            return Err(format!("OpenGL 3.3 required, got {version:?}"));
        }
        Ok((owner, gl))
    }

    pub(super) fn extension(&self, name: &CStr) -> Result<usize, String> {
        valid_address(unsafe { wglGetProcAddress(s(name)) })
            .ok_or_else(|| format!("Missing {name:?}"))
    }

    pub(super) fn supports_dx11(&self) -> bool {
        type Extensions = unsafe extern "system" fn(HDC) -> *const i8;
        let Ok(addr) = self.extension(c"wglGetExtensionsStringARB") else {
            return false;
        };
        unsafe {
            let list = std::mem::transmute::<usize, Extensions>(addr)(self.dc);
            !list.is_null()
                && CStr::from_ptr(list)
                    .to_bytes()
                    .split(|&b| b == b' ')
                    .any(|ext| ext == b"WGL_NV_DX_interop2")
        }
    }

    pub(super) fn make_current(&self) -> Result<(), String> {
        if unsafe { wglGetCurrentContext() } != self.context {
            unsafe { wglMakeCurrent(self.dc, self.context) }.map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

impl Drop for WindowContext {
    fn drop(&mut self) {
        unsafe {
            if !self.context.is_invalid() {
                if wglGetCurrentContext() == self.context {
                    let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
                }
                let _ = wglDeleteContext(self.context);
            }
            if !self.dc.is_invalid() {
                ReleaseDC(Some(self.window), self.dc);
            }
            let _ = DestroyWindow(self.window);
        }
    }
}

fn s(name: &CStr) -> PCSTR {
    PCSTR(name.as_ptr().cast())
}

fn valid_address(proc: windows::Win32::Foundation::PROC) -> Option<usize> {
    proc.map(|address| address as usize)
        .filter(|&address| address > 3 && address != usize::MAX)
}
