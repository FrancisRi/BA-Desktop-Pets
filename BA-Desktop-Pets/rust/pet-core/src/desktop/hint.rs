use super::{
    bubble_text::Text,
    notifications::Theme,
    platform::{self, Surface},
};
use ba_desktop_pets_core::WorkArea;
use glam::Vec2;
use windows::core::Result;

const LABEL: &str = "右键打开菜单";
const WIDTH: f32 = 148.0;
const HEIGHT: f32 = 40.0;

pub struct MenuHint {
    surface: Surface,
    style: (f32, Theme),
}

impl MenuHint {
    pub fn show(
        surface: &mut Option<Self>,
        model: WorkArea,
        areas: &[WorkArea],
        scale: f32,
        theme: Theme,
    ) -> Result<()> {
        let (width, height) = (
            (WIDTH * scale).round() as u32,
            (HEIGHT * scale).round() as u32,
        );
        let foot = Vec2::new((model.min.x + model.max.x) * 0.5, model.max.y);
        let mut position = foot + Vec2::new(-0.5 * width as f32, 5.0 * scale);
        if let Some(area) = areas.iter().min_by(|left, right| {
            foot.clamp(left.min, left.max)
                .distance_squared(foot)
                .total_cmp(&foot.clamp(right.min, right.max).distance_squared(foot))
        }) {
            position = position.clamp(
                area.min,
                (area.max - Vec2::new(width as f32, height as f32)).max(area.min),
            );
        }
        position = position.round();
        if let Some(hint) = surface.as_mut().filter(|hint| hint.style == (scale, theme)) {
            hint.surface.move_to(position);
            return Ok(());
        }

        let left = (40.0 * scale).round() as u32;
        let text = Text::new().and_then(|text| text.caption(LABEL, width, height, left, scale));
        let text = match text {
            Ok(text) => text,
            Err(_) => {
                let offset = left.saturating_sub((12.0 * scale).round() as u32);
                let width_at_offset = width - offset;
                let mask = platform::text_mask(width_at_offset, height, LABEL, "", scale)?;
                let mut pixels = vec![0; width as usize * height as usize];
                for (source, row) in mask
                    .chunks_exact(width_at_offset as usize)
                    .zip(pixels.chunks_exact_mut(width as usize))
                {
                    row[offset as usize..].copy_from_slice(source);
                }
                pixels
            }
        };
        let mut window = if let Some(hint) = surface.take() {
            hint.surface
        } else {
            let window = Surface::new(LABEL)?;
            window.set_click_through();
            window
        };
        window.paint_at(width, height, position, |pixels| {
            paint(pixels, width as usize, scale, theme, &text);
        })?;
        *surface = Some(Self {
            surface: window,
            style: (scale, theme),
        });
        Ok(())
    }
}

fn paint(pixels: &mut [u8], width: usize, scale: f32, theme: Theme, text: &[u8]) {
    let dark = theme.panel[0] < 128;
    let panel = if theme.contrast {
        theme.panel
    } else if dark {
        [48; 3]
    } else {
        [250; 3]
    };
    let accent = if theme.contrast {
        theme.ink
    } else if dark {
        [242, 202, 103]
    } else {
        [164, 110, 12]
    };
    let middle = Vec2::new(WIDTH * 0.5, HEIGHT * 0.5);
    let card = Vec2::new(70.0, 16.0);
    let mouse_center = Vec2::new(23.0, 20.0);
    let mouse_size = Vec2::new(5.5, 7.6);
    let coverage = |distance: f32| (0.5 - distance * scale).clamp(0.0, 1.0);
    for (index, pixel) in pixels.chunks_exact_mut(4).enumerate() {
        let point = (Vec2::new((index % width) as f32, (index / width) as f32) + 0.5) / scale;
        let edge = rounded_box(point - middle, card, 8.0);
        let inner = coverage(edge + 1.0 / scale);
        let border = (coverage(edge) - inner) * if theme.contrast { 1.0 } else { 0.35 };
        let shadow_edge = rounded_box(point - middle - Vec2::new(0.0, 1.7), card, 8.0);
        let fade = (1.0 - shadow_edge.max(0.0) / 3.0).clamp(0.0, 1.0);
        let shadow = if theme.contrast {
            0.0
        } else {
            fade * fade * if dark { 0.30 } else { 0.17 }
        };
        let mut result = [0.0, 0.0, 0.0, shadow];
        over(
            &mut result,
            panel,
            coverage(edge) * if theme.contrast { 1.0 } else { 0.97 },
        );
        over(&mut result, theme.border, border);

        let mouse = point - mouse_center;
        let rim = rounded_box(mouse, mouse_size, 4.2);
        let fill = rounded_box(mouse, mouse_size - 0.9, 3.3)
            .max(-mouse.x)
            .max(mouse.y + 0.6);
        over(&mut result, accent, coverage(fill));
        let body = coverage(rim) - coverage(rim + 0.95);
        let button_gap = coverage((mouse.y + 0.4).abs().max(mouse.x.abs() - 4.6) - 0.45);
        let buttons = coverage(mouse.x.abs().max(mouse.y + 0.4).max(-mouse.y - 6.4) - 0.45);
        over(
            &mut result,
            theme.ink,
            (body + button_gap.max(buttons)).min(1.0) * if theme.contrast { 1.0 } else { 0.76 },
        );
        over(&mut result, theme.ink, f32::from(text[index]) / 255.0);
        for (value, channel) in pixel.iter_mut().zip(result) {
            *value = (channel * 255.0).round() as u8;
        }
    }
}

fn rounded_box(point: Vec2, half_size: Vec2, radius: f32) -> f32 {
    let corner = point.abs() - half_size + radius;
    corner.max(Vec2::ZERO).length() + corner.max_element().min(0.0) - radius
}

fn over(output: &mut [f32; 4], color: [u8; 3], alpha: f32) {
    for channel in 0..3 {
        output[channel] =
            f32::from(color[channel]) / 255.0 * alpha + output[channel] * (1.0 - alpha);
    }
    output[3] = alpha + output[3] * (1.0 - alpha);
}
