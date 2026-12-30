use super::{
    bubble_text::Mask,
    notifications::Theme,
    platform::{self, Bitmap, Surface},
};
use glam::Vec2;
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::Gdi::{CreateRoundRectRgn, DeleteObject, SetWindowRgn},
        System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    },
    core::{BOOL, s, w},
};

// DWM owns the live backdrop. Keep it on its own click-through layer so the
// strength never fades the text, border or independently adjustable tint.
#[derive(Default)]
pub(super) struct Glass {
    layer: Option<Surface>,
    shown: Option<(u32, u32, i32, u8)>,
    unavailable: bool,
}

impl Glass {
    pub fn hide(&mut self) {
        if let Some(layer) = &mut self.layer {
            layer.hide();
        }
        self.shown = None;
    }

    pub fn move_to(&self, position: Vec2) {
        if self.shown.is_some()
            && let Some(layer) = &self.layer
        {
            layer.move_to(position);
        }
    }

    pub fn show(&mut self, front: HWND, position: Vec2, size: (u32, u32), scale: f32, level: u8) {
        if level == 0 || self.unavailable {
            self.hide();
            return;
        }
        if self.layer.is_none() {
            let Ok(layer) = Surface::new("BA Desktop Pets · Bubble Glass") else {
                self.unavailable = true;
                return;
            };
            layer.set_click_through();
            self.layer = Some(layer);
        }
        let (width, height) = size;
        let diameter = (22.0 * scale).round().min(width.min(height) as f32) as i32;
        let geometry = (width, height, diameter, level);
        if self.shown == Some(geometry) {
            self.move_to(position);
            return;
        }
        let layer = self.layer.as_mut().unwrap();
        if !configure_blur(layer.window, width, height, diameter) {
            self.hide();
            self.unavailable = true;
            return;
        }
        // The native kernel is fixed. Blend more rapidly at the low end so
        // the default level (8/24) already softens fine detail.
        let amount = f32::from(level.min(24));
        let alpha = (255.0 * (4.0 * amount) / (24.0 + 3.0 * amount)).round() as u8;
        if layer
            .paint_layer(width, height, position, alpha, front, |p| p.fill(0))
            .is_ok()
        {
            self.shown = Some(geometry);
        } else {
            self.hide();
        }
    }
}

fn configure_blur(window: HWND, width: u32, height: u32, diameter: i32) -> bool {
    // Optional user32 export. Without it the front layer still provides live
    // alpha blending. Never emulate a backdrop by capturing our own pixels.
    #[repr(C)]
    struct AccentPolicy {
        state: u32,
        flags: u32,
        color: u32,
        animation: u32,
    }
    #[repr(C)]
    struct Attribute {
        key: u32,
        data: *const AccentPolicy,
        size: usize,
    }
    type SetAttribute = unsafe extern "system" fn(HWND, *const Attribute) -> BOOL;
    const WCA_ACCENT_POLICY: u32 = 19;
    const ACCENT_ENABLE_BLURBEHIND: u32 = 3;
    const USE_WINDOW_REGION: u32 = 0x10;
    unsafe {
        let Ok(user) = GetModuleHandleW(w!("user32.dll")) else {
            return false;
        };
        let Some(proc) = GetProcAddress(user, s!("SetWindowCompositionAttribute")) else {
            return false;
        };
        let region = CreateRoundRectRgn(
            0,
            0,
            width as i32 + 1,
            height as i32 + 1,
            diameter,
            diameter,
        );
        if region.is_invalid() {
            return false;
        }
        // A successful SetWindowRgn transfers ownership to Windows.
        if SetWindowRgn(window, Some(region), false) == 0 {
            let _ = DeleteObject(region.into());
            return false;
        }
        let policy = AccentPolicy {
            state: ACCENT_ENABLE_BLURBEHIND,
            flags: USE_WINDOW_REGION,
            color: 0,
            animation: 0,
        };
        let set: SetAttribute = std::mem::transmute(proc);
        set(
            window,
            &Attribute {
                key: WCA_ACCENT_POLICY,
                data: &policy,
                size: size_of::<AccentPolicy>(),
            },
        )
        .as_bool()
    }
}

#[derive(Default)]
pub(super) struct Contrast {
    capture: Option<Bitmap>,
    sampled: Option<Instant>,
    ink: Option<[[u8; 3]; 2]>,
}

impl Contrast {
    pub fn colors(
        &mut self,
        last_position: Option<Vec2>,
        mask: &Mask,
        width: u32,
        opacity: u8,
        theme: Theme,
    ) -> [[u8; 3]; 2] {
        // At high opacity even a completely opposite backdrop cannot flip
        // the preferred text color. Avoid screen reads on the default path.
        if theme.contrast || opacity >= 65 {
            *self = Self::default();
            return [theme.ink; 2];
        }
        let mut ink = self.ink.unwrap_or([theme.ink; 2]);
        if let Some(position) = last_position
            && self
                .sampled
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(50))
        {
            self.sampled = Some(Instant::now());
            // Read the already composited panel, not the next window position.
            // Neither the background nor the glyphs are ever copied back.
            if let Ok(pixels) =
                platform::desktop_pixels(&mut self.capture, width, mask.height, position)
            {
                let split = mask.body_top.min(mask.height) as usize * width as usize;
                for (i, range) in [0..split, split..pixels.len()].into_iter().enumerate() {
                    ink[i] = readable_ink(&pixels[range.clone()], &mask.pixels[range], ink[i]);
                }
            }
        }
        self.ink = Some(ink);
        ink
    }
}

fn readable_ink(pixels: &[[u8; 4]], mask: &[u8], old: [u8; 3]) -> [u8; 3] {
    let mut sum = 0_u64;
    let mut count = 0_u64;
    for (&[b, g, r, _], &coverage) in pixels.iter().zip(mask).step_by(13) {
        if coverage == 0 {
            sum += 19 * u64::from(b) + 183 * u64::from(g) + 54 * u64::from(r);
            count += 256;
        }
    }
    // Hysteresis avoids shimmering text on moving mid-gray backgrounds.
    if sum > 124 * count {
        [0; 3]
    } else if sum < 112 * count {
        [255; 3]
    } else {
        old
    }
}

#[cfg(test)]
mod tests {
    use super::readable_ink;

    #[test]
    fn text_changes_with_composited_panel_without_sampling_itself() {
        let black = [0; 3];
        let white = [255; 3];
        assert_eq!(readable_ink(&[[220; 4]], &[0], white), black);
        assert_eq!(readable_ink(&[[20; 4]], &[0], black), white);
        for old in [black, white] {
            assert_eq!(readable_ink(&[[118; 4]], &[0], old), old);
            assert_eq!(readable_ink(&[[255; 4]], &[1], old), old);
        }
    }
}
