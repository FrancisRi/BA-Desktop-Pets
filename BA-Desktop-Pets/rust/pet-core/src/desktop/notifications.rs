use super::{
    bubble_text::{Mask, Text},
    codex::{self, Codex, Link},
    platform::{self, Surface},
};
use ba_desktop_pets_core::WorkArea;
use glam::Vec2;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read, Write},
    path::Path,
    time::Instant,
};
use windows::{
    Win32::{
        Graphics::Gdi::{COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor},
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            WindowsAndMessaging::{SPI_GETHIGHCONTRAST, SystemParametersInfoW},
        },
    },
    core::w,
};

#[derive(Deserialize, Serialize)]
pub struct Notice {
    #[serde(default)]
    source: String,
    #[serde(default)]
    phase: Phase,
    #[serde(default)]
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    codex: Option<Link>,
}

pub const MAX_IDLE_SECONDS: u64 = 300;

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    #[default]
    Message,
    Start,
    Progress,
    End,
    Interrupt,
    Error,
}

impl Notice {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut notice: Self =
            serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).ok()?;
        notice.source = notice.source.trim().chars().take(80).collect();
        notice.text = notice.text.trim().chars().take(1600).collect();
        if notice.text.is_empty() {
            notice.text = match notice.phase {
                Phase::Start => "任务开始了哦...",
                Phase::End => "任务已完成。",
                Phase::Interrupt => "任务已中断。",
                Phase::Error => "任务执行失败。",
                Phase::Message | Phase::Progress => return None,
            }
            .to_owned();
        }
        Some(notice)
    }

    pub fn preview() -> Self {
        Self {
            source: String::new(),
            phase: Phase::Message,
            text: "这是一条 Agent 测试消息。".into(),
            codex: None,
        }
    }

    fn body(&self) -> String {
        if self.source.is_empty() || self.source == "Codex" {
            self.text.clone()
        } else {
            format!("{} · {}", self.source, self.text)
        }
    }

    fn expired(&self, elapsed: u128, idle_seconds: u64, next: Option<&Notice>) -> bool {
        let duration = if next.is_none() && idle_seconds > 0 {
            u128::from(idle_seconds.min(MAX_IDLE_SECONDS)) * 1000
        } else {
            (4500 + self.text.encode_utf16().count() * 24).clamp(5000, 11000) as u128
        };
        let advance = next.is_some_and(|next| {
            matches!(self.phase, Phase::Start | Phase::Progress)
                || matches!(next.phase, Phase::Start)
        });
        elapsed >= duration || (elapsed >= 1300 && advance)
    }
}

pub enum Hook {
    Codex,
    CodexNotify(String),
    Agent(String),
}

pub fn hook(profile: &Path, kind: Hook) -> io::Result<()> {
    if let Hook::CodexNotify(input) = kind {
        let json: Value = serde_json::from_str(&input)?;
        if json["type"] != "agent-turn-complete" {
            return Err(io::Error::other("Unsupported Codex notification"));
        }
        return deliver(
            profile,
            json!({"source":"Codex","phase":"end","text":field(&json,"last-assistant-message")}),
        );
    }
    let mut input = Vec::new();
    io::stdin().take(1024 * 1024 + 1).read_to_end(&mut input)?;
    let value = (input.len() <= 1024 * 1024)
        .then(|| serde_json::from_slice::<Value>(&input).ok())
        .flatten();
    if let Some(value) = value {
        let preset = match &kind {
            Hook::Agent(preset) => preset.as_str(),
            _ => "codex",
        };
        if let Some(notice) = adapt(preset, &value)
            && let Err(error) = deliver(profile, notice)
        {
            eprintln!("BA Desktop Pets: {error}");
        }
    }
    io::stdout().write_all(b"{}\n")
}

fn adapt(preset: &str, value: &Value) -> Option<Value> {
    let event = field(value, "hook_event_name");
    let (source, phase, text) = match (preset, event, field(value, "status")) {
        ("codex", "UserPromptSubmit", _) => ("Codex", "start", ""),
        ("codex", "Stop", _) => ("Codex", "end", field(value, "last_assistant_message")),
        ("codex", "Interrupt", _) => ("Codex", "interrupt", ""),
        ("claude-code", "UserPromptSubmit", _) => ("Claude Code", "start", ""),
        ("claude-code", "Stop", _) => {
            ("Claude Code", "end", field(value, "last_assistant_message"))
        }
        ("claude-code", "StopFailure", _) => ("Claude Code", "error", ""),
        ("cursor", "beforeSubmitPrompt", _) => ("Cursor", "start", ""),
        ("cursor", "afterAgentResponse", _) => ("Cursor", "progress", field(value, "text")),
        ("cursor", "stop", "completed") => ("Cursor", "end", ""),
        ("cursor", "stop", "aborted") => ("Cursor", "interrupt", ""),
        ("cursor", "stop", "error") => ("Cursor", "error", ""),
        _ => return None,
    };
    let mut notice =
        json!({"source":source,"phase":phase,"text":text.chars().take(1600).collect::<String>()});
    if preset == "codex" {
        notice["codex"] = json!({"turn":field(value,"turn_id"),"session":field(value,"session_id"),"transcript":field(value,"transcript_path")});
        notice["codex"]["composer_prediction"] = json!(codex::is_prediction_hook(value));
        // Extract from the full Stop payload before the bubble display limit.
        if phase == "end"
            && let Ok(reply) = serde_json::from_str::<Value>(text)
            && let Some(suggestion) = reply["suggestion"].as_str()
        {
            notice["codex"]["suggestion"] =
                json!(suggestion.trim().chars().take(1594).collect::<String>());
        }
    }
    Some(notice)
}

fn deliver(profile: &Path, notice: Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(&notice)?;
    if platform::send_notice(&receiver_title(profile), &bytes) {
        Ok(())
    } else {
        Err(io::Error::other("桌宠接收器未运行"))
    }
}

fn field<'a>(json: &'a Value, key: &str) -> &'a str {
    json[key].as_str().unwrap_or_default()
}

pub fn receiver_title(profile: &Path) -> String {
    let mut identifier = DefaultHasher::new();
    profile
        .as_os_str()
        .to_string_lossy()
        .to_lowercase()
        .hash(&mut identifier);
    format!("BA Desktop Pets · 消息接收器 {:016x}", identifier.finish())
}

pub fn from_stdin(profile: &Path) -> io::Result<()> {
    let mut input = Vec::new();
    io::stdin()
        .take(platform::NOTICE_LIMIT as u64 + 1)
        .read_to_end(&mut input)?;
    if Notice::parse(&input).is_none() || !platform::send_notice(&receiver_title(profile), &input) {
        return Err(io::Error::other("消息无效或桌宠接收器未运行"));
    }
    Ok(())
}

#[derive(Default)]
pub struct Bubbles {
    waiting: VecDeque<Notice>,
    active: Option<(Notice, Instant)>,
    surface: Option<Surface>,
    text: Option<Text>,
    layout: Option<(String, String, u32, u32, f32, Mask)>,
    appearance: Option<(u8, u8, Theme)>,
    last_backdrop: Option<(Vec2, Instant)>,
    backdrop: Option<(Vec2, u32, Vec<[u8; 4]>)>,
    theme: Option<(Instant, Theme)>,
    codex: Codex,
    predictions: VecDeque<PredictionTurn>,
}

struct PredictionTurn {
    session: String,
    turn: String,
    suggestion_shown: bool,
}

impl Bubbles {
    pub fn theme(&mut self) -> Theme {
        if self
            .theme
            .is_none_or(|(since, _)| since.elapsed().as_secs() >= 1)
        {
            self.theme = Some((Instant::now(), Theme::read()));
        }
        self.theme.expect("the system theme is available").1
    }

    fn prediction_turn(&mut self, link: &Link) -> Option<&mut PredictionTurn> {
        if let Some(index) = self
            .predictions
            .iter()
            .position(|p| p.session == link.session && p.turn == link.turn)
        {
            return self.predictions.get_mut(index);
        }
        if !link.composer_prediction {
            return None;
        }
        self.predictions.truncate(127);
        self.predictions.push_front(PredictionTurn {
            session: link.session.clone(),
            turn: link.turn.clone(),
            suggestion_shown: false,
        });
        self.predictions.front_mut()
    }

    pub fn push(&mut self, mut notice: Notice) {
        if notice.source == "Codex"
            && let Some(link) = notice.codex.as_ref()
            && (!link.turn.is_empty() || !link.session.is_empty())
            && let Some(turn) = self.prediction_turn(link)
        {
            if turn.suggestion_shown || !matches!(notice.phase, Phase::End) {
                return;
            }
            let Some(suggestion) = link.suggestion.as_deref().filter(|s| !s.is_empty()) else {
                return;
            };
            turn.suggestion_shown = true;
            notice.text = format!("下一步建议：{suggestion}");
            notice.codex = None;
        }
        if notice.source == "Codex"
            && serde_json::from_str::<Value>(&notice.text).is_ok_and(|value| {
                value.as_object().is_some_and(|fields| {
                    fields.len() == 1
                        && fields
                            .get("suggestions")
                            .and_then(Value::as_array)
                            .is_some_and(Vec::is_empty)
                })
            })
        {
            return;
        }
        if let Some(link) = notice.codex.take() {
            let completion = matches!(notice.phase, Phase::End | Phase::Interrupt | Phase::Error);
            if self
                .codex
                .track(link, completion.then(|| notice.text.clone()))
                && completion
            {
                return;
            }
        }
        if self.waiting.len() < 128 {
            self.waiting.push_back(notice);
        }
    }

    pub fn paint(
        &mut self,
        actor: Option<(&str, WorkArea, f32)>,
        areas: &[WorkArea],
        opacity: u8,
        blur: u8,
        idle_seconds: u64,
    ) -> windows::core::Result<()> {
        for notice in self.codex.read() {
            self.push(Notice {
                source: "Codex".to_owned(),
                phase: if notice.finished {
                    Phase::End
                } else {
                    Phase::Progress
                },
                text: notice.text,
                codex: None,
            });
        }
        let Some((title, model, scale)) = actor else {
            if let Some(surface) = &mut self.surface {
                surface.hide();
            }
            self.appearance = None;
            self.backdrop = None;
            return Ok(());
        };
        let expired = self.active.as_ref().is_none_or(|(notice, since)| {
            notice.expired(
                since.elapsed().as_millis(),
                idle_seconds,
                self.waiting.front(),
            )
        });
        if expired {
            self.active = self
                .waiting
                .pop_front()
                .map(|notice| (notice, Instant::now()));
            self.appearance = None;
        }
        let Some((notice, _)) = &self.active else {
            if let Some(surface) = &mut self.surface {
                surface.hide();
            }
            self.backdrop = None;
            return Ok(());
        };
        let center = Vec2::new((model.min.x + model.max.x) * 0.5, model.min.y);
        let area = areas.iter().min_by(|left, right| {
            center
                .clamp(left.min, left.max)
                .distance_squared(center)
                .total_cmp(&center.clamp(right.min, right.max).distance_squared(center))
        });
        let width = (320.0 * scale)
            .round()
            .min(area.map_or(f32::MAX, |area| area.max.x - area.min.x))
            .max(1.0) as u32;
        let limit = area.map_or(1024, |area| (area.max.y - area.min.y).max(1.0) as u32);
        let body = notice.body();
        let theme = self.theme();
        let layout_changed = self
            .layout
            .as_ref()
            .is_none_or(|(name, message, w, h, dpi, _)| {
                name != title || message != &body || *w != width || *h != limit || *dpi != scale
            });
        if layout_changed {
            if self.text.is_none() {
                self.text = Text::new().ok();
            }
            let layout = self
                .text
                .as_ref()
                .and_then(|renderer| renderer.mask(title, &body, width, limit, scale).ok());
            let layout = if let Some(layout) = layout {
                layout
            } else {
                let lines = body
                    .lines()
                    .map(|line| line.chars().count().max(1).div_ceil(23))
                    .sum::<usize>();
                let height =
                    (((45.0 + lines.clamp(1, 6) as f32 * 19.0) * scale).round() as u32).min(limit);
                Mask {
                    pixels: platform::text_mask(width, height, title, &body, scale)?,
                    height,
                    body_top: (31.0 * scale).round() as u32,
                }
            };
            self.layout = Some((title.to_owned(), body.clone(), width, limit, scale, layout));
        }
        let layout = &self
            .layout
            .as_ref()
            .expect("the active bubble has a layout")
            .5;
        let height = layout.height;
        let gap = (8.0 * scale).round();
        let mut position = center - Vec2::new(width as f32 * 0.5, height as f32 + gap);
        if let Some(area) = area {
            if position.y < area.min.y && model.max.y + gap + height as f32 <= area.max.y {
                position.y = model.max.y + gap;
            }
            position = position.clamp(
                area.min,
                (area.max - Vec2::new(width as f32, height as f32)).max(area.min),
            );
        }
        position = position.round();
        if self.surface.is_none() {
            let surface = Surface::new("BA Desktop Pets · Rust Agent")?;
            surface.set_click_through();
            self.surface = Some(surface);
        }
        let surface = self.surface.as_mut().expect("the bubble owns a surface");
        let same_appearance = !layout_changed && self.appearance == Some((opacity, blur, theme));
        let use_blur = blur > 0 && opacity < 100 && !theme.contrast;
        let backdrop_due = use_blur
            && self
                .last_backdrop
                .is_none_or(|(_, since)| since.elapsed().as_millis() >= 120);
        if same_appearance && !backdrop_due {
            surface.move_to(position);
            return Ok(());
        }
        let radius = (blur as f32 * scale).round() as usize;
        let backdrop = if !theme.contrast && opacity < 100 {
            self.last_backdrop = Some((position, Instant::now()));
            platform::desktop_pixels(width, height, position)
                .ok()
                .map(|mut pixels| {
                    if let Some((prior, stride, clean)) = &self.backdrop {
                        let previous_height = clean.len() / *stride as usize;
                        let offset = position - *prior;
                        for (index, pixel) in pixels.iter_mut().enumerate() {
                            let x = index as i32 % width as i32 + offset.x as i32;
                            let y = index as i32 / width as i32 + offset.y as i32;
                            if (0..*stride as i32).contains(&x)
                                && (0..previous_height as i32).contains(&y)
                            {
                                *pixel = clean[y as usize * *stride as usize + x as usize];
                            }
                        }
                    }
                    self.backdrop = Some((position, width, pixels.clone()));
                    if use_blur {
                        blur_backdrop(pixels, width as usize, height as usize, radius)
                    } else {
                        pixels
                    }
                })
        } else {
            None
        };
        let tint = if theme.contrast {
            1.0
        } else {
            f32::from(opacity) / 100.0
        };
        let boundary = layout.body_top.min(height) as usize * width as usize;
        let ink = |start: usize, end: usize| match backdrop.as_ref() {
            Some(backdrop) if start < end && !theme.contrast => {
                let (sum, samples) = backdrop[start..end].iter().step_by(16).fold(
                    (0_u32, 0_u32),
                    |(sum, count), &[b, g, r, _]| {
                        (
                            sum + ((19 * u32::from(b) + 183 * u32::from(g) + 54 * u32::from(r))
                                / 256),
                            count + 1,
                        )
                    },
                );
                let neutral = f32::from(theme.panel[0]);
                let shade =
                    if neutral * tint + (sum as f32 / samples as f32) * (1.0 - tint) >= 118.0 {
                        0
                    } else {
                        255
                    };
                [shade; 3]
            }
            _ => theme.ink,
        };
        let title_ink = ink(0, boundary);
        let body_ink = ink(boundary, width as usize * height as usize);
        surface.set_title(&format!("BA Desktop Pets · Rust Agent\n{body}"));
        surface.paint_at(width, height, position, |pixels| {
            for (index, (pixel, &mask)) in
                pixels.chunks_exact_mut(4).zip(&layout.pixels).enumerate()
            {
                let x = (index % width as usize) as f32 + 0.5;
                let y = (index / width as usize) as f32 + 0.5;
                let corner_radius =
                    (11.0 * scale).min((width.min(height) as f32 * 0.5 - 0.5).max(0.0));
                let corner = Vec2::new(x, y).clamp(
                    Vec2::splat(corner_radius),
                    Vec2::new(width as f32 - corner_radius, height as f32 - corner_radius),
                );
                let edge_distance = (corner_radius - corner.distance(Vec2::new(x, y)))
                    .min(x - 0.5)
                    .min(y - 0.5)
                    .min(width as f32 - 0.5 - x)
                    .min(height as f32 - 0.5 - y);
                let shape = (edge_distance + 0.5).clamp(0.0, 1.0);
                let inside = (edge_distance - 0.5).clamp(0.0, 1.0);
                let border = (shape - inside) * if theme.contrast { 1.0 } else { 75.0 / 255.0 };
                let ink = f32::from(mask) / 255.0;
                let letters = if index < boundary {
                    title_ink
                } else {
                    body_ink
                };
                let background = if use_blur && backdrop.is_some() {
                    shape
                } else {
                    shape * tint
                };
                for channel in 0..3 {
                    let base = f32::from(theme.panel[channel]);
                    let base = if use_blur {
                        backdrop.as_ref().map_or(base, |colors| {
                            base * tint + f32::from(colors[index][channel]) * (1.0 - tint)
                        })
                    } else {
                        base
                    };
                    let line = f32::from(theme.border[channel]) * border;
                    pixel[channel] = ((base * background * (1.0 - border) + line) * (1.0 - ink)
                        + f32::from(letters[channel]) * ink)
                        .round() as u8;
                }
                let alpha = border + background * (1.0 - border);
                pixel[3] = ((ink + alpha * (1.0 - ink)) * 255.0).round() as u8;
            }
        })?;
        self.appearance = Some((opacity, blur, theme));
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub panel: [u8; 3],
    pub ink: [u8; 3],
    pub border: [u8; 3],
    pub contrast: bool,
}

impl Theme {
    fn read() -> Self {
        let mut light = 1_u32;
        let mut size = size_of::<u32>() as u32;
        let mut settings = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        unsafe {
            let _ = RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some(std::ptr::from_mut(&mut light).cast()),
                Some(&mut size),
            );
            let contrast = SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                settings.cbSize,
                Some(std::ptr::from_mut(&mut settings).cast()),
                Default::default(),
            )
            .is_ok()
                && settings.dwFlags.contains(HCF_HIGHCONTRASTON);
            if contrast {
                let channels = |raw: u32| [(raw >> 16) as u8, (raw >> 8) as u8, raw as u8];
                let text = channels(GetSysColor(COLOR_WINDOWTEXT));
                Self {
                    panel: channels(GetSysColor(COLOR_WINDOW)),
                    ink: text,
                    border: text,
                    contrast,
                }
            } else if light == 0 {
                Self {
                    panel: [30; 3],
                    ink: [255; 3],
                    border: [198; 3],
                    contrast,
                }
            } else {
                Self {
                    panel: [247; 3],
                    ink: [0; 3],
                    border: [86; 3],
                    contrast,
                }
            }
        }
    }
}

fn blur_backdrop(source: Vec<[u8; 4]>, width: usize, height: usize, radius: usize) -> Vec<[u8; 4]> {
    fn pass(
        source: &[[u8; 4]],
        output: &mut [[u8; 4]],
        lines: usize,
        length: usize,
        radius: usize,
        pixel: impl Fn(usize, usize) -> usize,
    ) {
        let samples = (radius * 2 + 1) as u32;
        for line in 0..lines {
            let mut sum = [0_u32; 3];
            for sample in 0..=radius * 2 {
                let color = source[pixel(line, sample.saturating_sub(radius).min(length - 1))];
                for (sum, channel) in sum.iter_mut().zip(color) {
                    *sum += u32::from(channel);
                }
            }
            for x in 0..length {
                let destination = &mut output[pixel(line, x)];
                let old = source[pixel(line, x.saturating_sub(radius))];
                let new = source[pixel(line, (x + radius + 1).min(length - 1))];
                for c in 0..3 {
                    destination[c] = ((sum[c] + samples / 2) / samples) as u8;
                    sum[c] = sum[c] + u32::from(new[c]) - u32::from(old[c]);
                }
                destination[3] = 255;
            }
        }
    }
    let mut horizontal = vec![[0; 4]; source.len()];
    let mut output = vec![[0; 4]; source.len()];
    pass(&source, &mut horizontal, height, width, radius, |y, x| {
        y * width + x
    });
    pass(&horizontal, &mut output, width, height, radius, |x, y| {
        y * width + x
    });
    output
}

#[cfg(test)]
mod tests {
    use super::{Bubbles, Notice, Phase, adapt};
    use serde_json::{Value, json};

    fn send_hook(bubbles: &mut Bubbles, mut event: Value, turn: &str) {
        event["session_id"] = json!("test-session");
        event["turn_id"] = json!(turn);
        let wire = serde_json::to_vec(&adapt("codex", &event).unwrap()).unwrap();
        bubbles.push(Notice::parse(&wire).unwrap());
    }

    #[test]
    fn composer_prediction_only_shows_its_finished_suggestion() {
        let mut bubbles = Bubbles::default();
        let start = json!({"hook_event_name":"UserPromptSubmit", "transcript_path":null,
            "prompt":"Predict the next input.\n\nReturn only JSON matching this schema: {\"type\":\"object\",\"properties\":{\"suggestion\":{\"type\":[\"string\",\"null\"]}},\"required\":[\"suggestion\"]}."});
        let stop = |reply: &str| json!({"hook_event_name":"Stop", "last_assistant_message":reply});
        let interrupt = json!({"hook_event_name":"Interrupt"});
        send_hook(&mut bubbles, start.clone(), "predict-1");
        send_hook(&mut bubbles, start.clone(), "predict-2");
        send_hook(
            &mut bubbles,
            json!({"hook_event_name":"UserPromptSubmit", "prompt":"查看预测功能"}),
            "user",
        );
        send_hook(&mut bubbles, interrupt.clone(), "predict-2");
        send_hook(&mut bubbles, interrupt.clone(), "predict-1");
        let result = stop(r#"{"confidence_score":0.9,"suggestion":"  运行回归测试  "}"#);
        send_hook(&mut bubbles, result.clone(), "predict-1");
        send_hook(&mut bubbles, result, "predict-1");
        send_hook(&mut bubbles, interrupt.clone(), "predict-1");
        for (i, reply) in [
            r#"{"suggestion":null}"#,
            r#"{"suggestion":"   "}"#,
            "invalid",
            "",
        ]
        .iter()
        .enumerate()
        {
            let id = i.to_string();
            send_hook(&mut bubbles, start.clone(), &id);
            send_hook(&mut bubbles, stop(reply), &id);
        }
        send_hook(&mut bubbles, interrupt, "user");
        let texts: Vec<_> = bubbles.waiting.iter().map(Notice::body).collect();
        assert_eq!(
            texts,
            [
                "任务开始了哦...",
                "下一步建议：运行回归测试",
                "任务已中断。"
            ]
        );
    }

    #[test]
    fn prediction_json_is_scoped_to_the_sample_and_parsed_before_truncation() {
        let mut bubbles = Bubbles::default();
        let prompt =
            r#"Predict the next message and return {"suggestion": "...", "confidence_score": 0.9}"#;
        send_hook(
            &mut bubbles,
            json!({"hook_event_name":"UserPromptSubmit", "prompt":prompt,
            "transcript_path":"user-rollout.jsonl"}),
            "ordinary",
        );
        let reply = r#"{"suggestion":"an ordinary JSON reply"}"#;
        send_hook(
            &mut bubbles,
            json!({"hook_event_name":"Stop","last_assistant_message":reply}),
            "ordinary",
        );
        send_hook(
            &mut bubbles,
            json!({"hook_event_name":"UserPromptSubmit","transcript_path":null,"prompt":prompt}),
            "sample",
        );
        let long_reply =
            json!({"padding":" ".repeat(2000),"suggestion":"检查运行结果"}).to_string();
        send_hook(
            &mut bubbles,
            json!({"hook_event_name":"Stop","last_assistant_message":long_reply}),
            "sample",
        );
        send_hook(
            &mut bubbles,
            json!({"hook_event_name":"Stop","thread_source":"composer_predictions",
            "last_assistant_message":r#"{"suggestion":"查看变更"}"#}),
            "marked",
        );
        assert_eq!(
            bubbles.waiting.iter().map(Notice::body).collect::<Vec<_>>(),
            [
                "任务开始了哦...",
                reply,
                "下一步建议：检查运行结果",
                "下一步建议：查看变更"
            ]
        );
    }

    #[test]
    fn empty_codex_suggestions_do_not_queue_a_bubble() {
        let mut bubbles = Bubbles::default();
        for text in [r#"{"suggestions":[]}"#, "{\n  \"suggestions\": [ ]\n}"] {
            bubbles.push(Notice {
                source: "Codex".into(),
                phase: Phase::End,
                text: text.into(),
                codex: None,
            });
        }
        assert!(bubbles.waiting.is_empty());

        for (source, text) in [
            ("Codex", "任务已完成。"),
            ("Codex", r#"{"suggestions":["下一步"]}"#),
            ("Codex", r#"{"suggestions":[],"status":"完成"}"#),
            ("自定义", r#"{"suggestions":[]}"#),
        ] {
            bubbles.push(Notice {
                source: source.into(),
                phase: Phase::End,
                text: text.into(),
                codex: None,
            });
        }
        assert_eq!(bubbles.waiting.len(), 4);
    }

    #[test]
    fn idle_duration_is_configurable_without_delaying_new_messages() {
        let message = Notice::preview();
        assert!(!message.expired(4999, 0, None));
        assert!(message.expired(5000, 0, None));
        assert!(!message.expired(1999, 2, None));
        assert!(message.expired(2000, 2, None));
        assert!(!message.expired(59000, 60, None));
        assert!(message.expired(60000, 60, None));
        assert!(message.expired(5000, 60, Some(&Notice::preview())));
        let progress = Notice {
            phase: Phase::Progress,
            ..Notice::preview()
        };
        assert!(!progress.expired(1299, 300, Some(&message)));
        assert!(progress.expired(1300, 300, Some(&message)));
        let long = Notice {
            text: "字".repeat(1000),
            ..Notice::preview()
        };
        assert!(!long.expired(10999, 0, None));
        assert!(long.expired(11000, 0, None));
    }
}
