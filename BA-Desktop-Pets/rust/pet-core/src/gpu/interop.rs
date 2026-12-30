//! The GL worker owns all WGL registrations. The desktop thread only borrows
//! unlocked D3D textures, never the GL context or a mapped pointer.
use super::{PixelTransfer, ReadRect, WindowContext, check_error, complete_framebuffer, program};
use glow::{HasContext, PixelUnpackData};
use std::{ffi::c_void, sync::Arc};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Graphics::{
            Direct3D11::*,
            Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
        },
    },
    core::{BOOL, Interface},
};

type Open = unsafe extern "system" fn(*mut c_void) -> HANDLE;
type Close = unsafe extern "system" fn(HANDLE) -> BOOL;
type Register = unsafe extern "system" fn(HANDLE, *mut c_void, u32, u32, u32) -> HANDLE;
type Unregister = unsafe extern "system" fn(HANDLE, HANDLE) -> BOOL;
type Access = unsafe extern "system" fn(HANDLE, i32, *const HANDLE) -> BOOL;

pub struct SharedFrame {
    pub texture: Arc<ID3D11Texture2D>,
    pub extent: [i32; 2],
    pub height: i32,
}

struct Slot {
    texture: Arc<ID3D11Texture2D>,
    name: glow::Texture,
    object: HANDLE,
    extent: [i32; 2],
}

pub(super) struct Interop {
    device: ID3D11Device,
    handle: HANDLE,
    close: Close,
    register: Register,
    unregister: Unregister,
    lock: Access,
    unlock: Access,
    slots: Vec<Slot>,
    color: glow::Framebuffer,
    mask: glow::Framebuffer,
    mask_texture: glow::Texture,
    mask_size: [i32; 2],
    shader: glow::Program,

    width: Option<glow::UniformLocation>,
}

impl Interop {
    pub fn uses(&self, device: &ID3D11Device) -> bool {
        &self.device == device
    }

    pub fn dispose(mut self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.color);
            gl.delete_framebuffer(self.mask);
            gl.delete_texture(self.mask_texture);
            gl.delete_program(self.shader);
            for slot in self.slots.drain(..) {
                if (self.unregister)(self.handle, slot.object).as_bool() {
                    gl.delete_texture(slot.name);
                }
            }
        }
    }

    pub fn new(
        gl: &glow::Context,
        window: &WindowContext,
        device: &ID3D11Device,
    ) -> Result<Self, String> {
        if !window.supports_dx11() {
            return Err("WGL_NV_DX_interop2 unavailable".into());
        }
        unsafe {
            macro_rules! function {
                ($name:literal, $ty:ty) => {
                    std::mem::transmute::<usize, $ty>(window.extension($name)?)
                };
            }
            let open = function!(c"wglDXOpenDeviceNV", Open);
            let close = function!(c"wglDXCloseDeviceNV", Close);
            let register = function!(c"wglDXRegisterObjectNV", Register);
            let unregister = function!(c"wglDXUnregisterObjectNV", Unregister);
            let lock = function!(c"wglDXLockObjectsNV", Access);
            let unlock = function!(c"wglDXUnlockObjectsNV", Access);
            let shader = program(gl, include_str!("resolve.vert"), include_str!("mask.frag"))?;
            let color = gl.create_framebuffer()?;
            let mask = gl.create_framebuffer()?;
            let mask_texture = gl.create_texture()?;
            let handle = open(device.as_raw());
            if handle.is_invalid() {
                return Err("WGL rejected the D3D11 device".into());
            }
            Ok(Self {
                device: device.clone(),
                handle,
                close,
                register,
                unregister,
                lock,
                unlock,
                slots: Vec::new(),
                color,
                mask,
                mask_texture,
                mask_size: [0; 2],
                shader,

                width: gl.get_uniform_location(shader, "width"),
            })
        }
    }

    fn acquire(&mut self, gl: &glow::Context, rect: &ReadRect) -> Result<usize, String> {
        let extent = [rect.width, rect.height].map(|v| (v + 63) / 64 * 64);
        let available = |s: &Slot| Arc::strong_count(&s.texture) == 1;
        if let Some((index, _)) = self
            .slots
            .iter()
            .enumerate()
            .find(|(_, s)| available(s) && s.extent[0] >= extent[0] && s.extent[1] >= extent[1])
        {
            return Ok(index);
        }
        unsafe {
            if let Some(index) = self.slots.iter().position(available) {
                let old = self.slots.swap_remove(index);
                (self.unregister)(self.handle, old.object)
                    .ok()
                    .map_err(|e| e.to_string())?;
                gl.delete_texture(old.name);
            }
            if self.slots.len() >= 2 {
                return Err("Shared frame queue full".into());
            }
            let desc = D3D11_TEXTURE2D_DESC {
                Width: extent[0] as u32,
                Height: extent[1] as u32,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                ..Default::default()
            };
            let mut texture = None;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut texture))
                .map_err(|e| e.to_string())?;
            let texture = texture.ok_or("Missing D3D texture")?;
            let name = gl.create_texture()?;
            // WGL_ACCESS_READ_WRITE_NV. The mask shader reads the resolved color.
            let object = (self.register)(
                self.handle,
                texture.as_raw(),
                name.0.get(),
                glow::TEXTURE_2D,
                0,
            );
            if object.is_invalid() {
                gl.delete_texture(name);
                return Err("WGL could not register BGRA texture".into());
            }
            self.slots.push(Slot {
                texture: Arc::new(texture),
                name,
                object,
                extent,
            });
            Ok(self.slots.len() - 1)
        }
    }

    // Lock before issuing any scene draws so WGL cannot stall on those draws.
    pub fn begin(&mut self, gl: &glow::Context, rect: &ReadRect) -> Result<Locked, String> {
        let index = self.acquire(gl, rect)?;
        let slot = &self.slots[index];
        unsafe {
            if !(self.lock)(self.handle, 1, &slot.object).as_bool() {
                return Err("WGL lock failed".into());
            }
            let guard = Locked {
                handle: self.handle,
                object: slot.object,
                release: self.unlock,
                index,
                color: self.color,
            };
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.color));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(slot.name),
                0,
            );
            complete_framebuffer(gl)?;
            Ok(guard)
        }
    }

    pub fn export(
        &mut self,
        gl: &glow::Context,
        mut guard: Locked,
        rect: &ReadRect,
        transfer: &mut PixelTransfer,
        output: &mut Vec<u8>,
    ) -> Result<SharedFrame, String> {
        let slot = &self.slots[guard.index];
        unsafe {
            let words = (rect.width + 31) / 32;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.mask));
            if self.mask_size[0] < words || self.mask_size[1] < rect.height {
                self.mask_size = [
                    words.max(self.mask_size[0]),
                    slot.extent[1].max(self.mask_size[1]),
                ];
                gl.bind_texture(glow::TEXTURE_2D, Some(self.mask_texture));
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RG32UI as i32,
                    self.mask_size[0],
                    self.mask_size[1],
                    0,
                    glow::RG_INTEGER,
                    glow::UNSIGNED_INT,
                    PixelUnpackData::Slice(None),
                );
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(self.mask_texture),
                    0,
                );
                complete_framebuffer(gl)?;
            }
            gl.viewport(0, 0, words, rect.height);
            gl.use_program(Some(self.shader));
            gl.bind_texture(glow::TEXTURE_2D, Some(slot.name));
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::NEAREST as i32,
            );
            gl.uniform_1_i32(self.width.as_ref(), rect.width);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            check_error(gl, "packing coverage")?;
            let area = ReadRect {
                left: 0,
                top: 0,
                width: words,
                height: rect.height,
            };
            output.resize((words * rect.height * 8) as usize, 0);
            if !transfer.read(gl, &area, output, glow::RG_INTEGER, glow::UNSIGNED_INT) {
                gl.read_pixels(
                    0,
                    0,
                    words,
                    rect.height,
                    glow::RG_INTEGER,
                    glow::UNSIGNED_INT,
                    glow::PixelPackData::Slice(Some(output)),
                );
            }
            gl.bind_texture(glow::TEXTURE_2D, None);
            check_error(gl, "coverage transfer")?;
            guard.unlock()?;
            Ok(SharedFrame {
                texture: slot.texture.clone(),
                extent: slot.extent,
                height: rect.height,
            })
        }
    }
}

impl Drop for Interop {
    fn drop(&mut self) {
        // Dropped before the owning WindowContext on its GL thread.
        unsafe {
            for slot in &self.slots {
                let _ = (self.unregister)(self.handle, slot.object);
            }
            let _ = (self.close)(self.handle);
        }
    }
}

// Remains local to draw_scene. A failed GL operation must not strand a
// locked resource when rendering the same pose on the layered backend.
pub(super) struct Locked {
    handle: HANDLE,
    object: HANDLE,
    release: Access,
    index: usize,
    pub color: glow::Framebuffer,
}

impl Locked {
    fn unlock(&mut self) -> Result<(), String> {
        if !self.object.is_invalid() {
            let object = std::mem::take(&mut self.object);
            if !unsafe { (self.release)(self.handle, 1, &object) }.as_bool() {
                return Err("WGL unlock failed".into());
            }
        }
        Ok(())
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = self.unlock();
    }
}
