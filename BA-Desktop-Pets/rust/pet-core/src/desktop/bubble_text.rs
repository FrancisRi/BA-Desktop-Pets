use super::platform::Bitmap;
use std::slice;
use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::GdiFlush,
        },
    },
    core::{Result, w},
};
use windows_numerics::Vector2;

pub struct Text {
    write: IDWriteFactory,
    draw: ID2D1Factory,
}

#[cfg(test)]
mod tests {
    use super::Text;

    #[test]
    fn bubble_bottom_padding_is_two_thirds_of_the_top() {
        let renderer = Text::new().unwrap();
        for scale in [1.0_f32, 1.25, 2.0] {
            let width = (320.0 * scale).round() as u32;
            for count in [3, 4] {
                let body = std::iter::repeat_n("这一行用于检查气泡高度 gyp", count)
                    .collect::<Vec<_>>()
                    .join("\n");
                let mask = renderer.mask("Kokona", &body, width, 1000, scale).unwrap();
                let last_ink = mask
                    .pixels
                    .chunks_exact(width as usize)
                    .rposition(|row| row.iter().any(|&alpha| alpha > 0))
                    .unwrap() as u32;
                let top = mask
                    .pixels
                    .chunks_exact(width as usize)
                    .position(|row| row.iter().any(|&alpha| alpha > 0))
                    .unwrap() as u32;
                let bottom = mask.height - last_ink - 1;
                assert_eq!(
                    bottom,
                    (top * 2 + 1) / 3,
                    "{count} lines at {scale}: top={top}, bottom={bottom}"
                );
            }
        }
    }
}

pub struct Mask {
    pub pixels: Vec<u8>,
    pub height: u32,
    pub body_top: u32,
}

impl Text {
    pub fn new() -> Result<Self> {
        unsafe {
            Ok(Self {
                write: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
                draw: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
            })
        }
    }

    fn layout(
        &self,
        text: &str,
        size: f32,
        weight: DWRITE_FONT_WEIGHT,
        width: u32,
        height: u32,
    ) -> Result<(IDWriteTextLayout, u32)> {
        let text: Vec<_> = text.encode_utf16().collect();
        unsafe {
            let format = self.write.CreateTextFormat(
                w!("Segoe UI"),
                None::<&IDWriteFontCollection>,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("zh-CN"),
            )?;
            let layout =
                self.write
                    .CreateTextLayout(&text, &format, width as f32, height as f32)?;
            let sign = self.write.CreateEllipsisTrimmingSign(&format)?;
            layout.SetTrimming(
                &DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                },
                &sign,
            )?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            let line_height = if text.is_empty() {
                0
            } else {
                (metrics.height.ceil() as u32).min(height)
            };
            Ok((layout, line_height))
        }
    }

    pub fn mask(
        &self,
        title: &str,
        body: &str,
        width: u32,
        limit: u32,
        scale: f32,
    ) -> Result<Mask> {
        let px = |value: f32| (value * scale).round().max(1.0) as u32;
        let padding = px(14.0).min(width / 4);
        let vertical_padding = px(8.0);
        let text_width = width - 2 * padding;
        let size = px(16.0) as f32;
        let (title, title_height) = self.layout(
            title,
            size,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            text_width,
            px(28.0),
        )?;
        let (body, body_height) =
            self.layout(body, size, DWRITE_FONT_WEIGHT_MEDIUM, text_width, px(120.0))?;
        let body_top = vertical_padding
            + title_height
            + if title_height > 0 && body_height > 0 {
                px(3.0)
            } else {
                0
            };
        let height = (body_top + body_height + vertical_padding)
            .min(limit)
            .max(1);
        let mut pixels = self.draw_mask(
            width,
            height,
            &[
                (&title, padding, vertical_padding),
                (&body, padding, body_top),
            ],
        )?;
        // Use actual glyph bounds. Bottom padding is two thirds of the visible
        // top-to-title distance, without clipping antialiased edges.
        let top = pixels
            .chunks_exact(width as usize)
            .position(|row| row.iter().any(|&alpha| alpha > 0))
            .unwrap_or(0) as u32;
        let height = pixels
            .chunks_exact(width as usize)
            .rposition(|row| row.iter().any(|&alpha| alpha > 0))
            .map_or(height, |last| {
                ((last as u32 + 1) + (top * 2 + 1) / 3).min(limit.max(1))
            });
        pixels.resize(width as usize * height as usize, 0);
        Ok(Mask {
            pixels,
            height,
            body_top,
        })
    }

    pub fn caption(
        &self,
        text: &str,
        width: u32,
        height: u32,
        left: u32,
        scale: f32,
    ) -> Result<Vec<u8>> {
        let (layout, line_height) = self.layout(
            text,
            (13.0 * scale).round(),
            DWRITE_FONT_WEIGHT_MEDIUM,
            width
                .saturating_sub(left + (10.0 * scale).round() as u32)
                .max(1),
            height,
        )?;
        self.draw_mask(
            width,
            height,
            &[(&layout, left, height.saturating_sub(line_height) / 2)],
        )
    }

    fn draw_mask(
        &self,
        width: u32,
        height: u32,
        lines: &[(&IDWriteTextLayout, u32, u32)],
    ) -> Result<Vec<u8>> {
        let bitmap = Bitmap::new(width, height)?;
        let rect = RECT {
            right: width as i32,
            bottom: height as i32,
            ..Default::default()
        };
        unsafe {
            let target = self
                .draw
                .CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    usage: D2D1_RENDER_TARGET_USAGE_GDI_COMPATIBLE,
                    ..Default::default()
                })?;
            target.BindDC(bitmap.context, &rect)?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let ink = target.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                },
                None,
            )?;
            target.BeginDraw();
            target.Clear(Some(&D2D1_COLOR_F::default()));
            for &(layout, left, top) in lines {
                target.DrawTextLayout(
                    Vector2 {
                        X: left as f32,
                        Y: top as f32,
                    },
                    layout,
                    &ink,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
            target.EndDraw(None, None)?;
            let _ = GdiFlush();
            let bytes = slice::from_raw_parts(
                bitmap.bits.cast::<u8>(),
                width as usize * height as usize * 4,
            );
            Ok(bytes.chunks_exact(4).map(|pixel| pixel[3]).collect())
        }
    }
}
