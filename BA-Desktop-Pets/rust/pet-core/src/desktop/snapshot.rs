use ba_desktop_pets_core::{DesktopView, GpuRenderer, Mode, Model, Outline, Playback, View};
use glam::Vec2;
use std::{error::Error, fs::File, io::BufWriter, path::Path};

pub fn write(
    model: &Model,
    path: &Path,
    mode: Option<Mode>,
    clip: Option<&str>,
    seconds: Option<f32>,
    zoom: f32,
    force_software: bool,
) -> Result<(), Box<dyn Error>> {
    let playback = Playback::new(model, mode.unwrap_or(Mode::Cafe), 1);
    let frame = if let Some(clip) = clip {
        let (index, (_, duration)) = model
            .clips()
            .enumerate()
            .find(|(_, (name, _))| name.eq_ignore_ascii_case(clip))
            .ok_or_else(|| format!("模型中没有动作 {clip}"))?;
        Some((index, seconds.unwrap_or(0.0).clamp(0.0, duration)))
    } else {
        playback
            .sample()
            .map(|sample| (sample.clip, seconds.unwrap_or(sample.seconds).max(0.0)))
    };
    let areas = super::platform::work_areas();
    let desktop = areas.first().and_then(|area| {
        let position = area.min + (area.max - area.min) * Vec2::new(0.72, 0.83);
        DesktopView::new(&areas, position, zoom)
    });
    let view = View {
        desktop,
        pitch: -5.0_f32.to_radians(),
        outline: Outline::Mesh(0.6),
        ..View::default()
    };
    let side = desktop.map_or((384.0 * zoom).round() as u32, DesktopView::surface_size);
    let mut pixels = Vec::new();
    let hardware = (!force_software)
        .then(|| {
            GpuRenderer::new(model)
                .and_then(|mut gpu| gpu.render_fit(model, frame, None, view, side, &mut pixels))
                .ok()
                .map(|(_, _, side)| side)
        })
        .flatten();
    let side = match hardware {
        Some(side) => side,
        None => model.render_fit(frame, None, view, side, &mut pixels)?.1,
    };
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        let alpha = u16::from(pixel[3]);
        if alpha > 0 {
            for value in &mut pixel[..3] {
                *value = (u16::from(*value) * 255 + alpha / 2)
                    .div_euclid(alpha)
                    .min(255) as u8;
            }
        }
    }
    let mut png = png::Encoder::new(BufWriter::new(File::create(path)?), side, side);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    let mut writer = png.write_header()?;
    writer.write_image_data(&pixels)?;
    writer.finish()?;
    Ok(())
}
