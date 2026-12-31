use super::{
    bubble_glass::{Contrast, Glass},
    bubble_text::{Mask, Text},
    codex::{self, Codex, Link},
    platform::{self, Surface},
};
use ba_desktop_pets_core::{Action, Event, Mode, Playback, WorkArea};
use glam::Vec2;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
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
pub const DEFAULT_START: &str = "任务开始了哦...";

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum SubmitAction {
    Bubble,
    Animation,
    Mode,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Animation {
    #[default]
    HeadPat,
    Ex,
}

#[derive(Deserialize, Serialize)]
#[serde(default)]
pub struct PromptSubmit {
    actions: BTreeSet<SubmitAction>,
    text: String,
    animation: Animation,
    mode: Mode,
}

impl Default for PromptSubmit {
    fn default() -> Self {
        Self {
            actions: BTreeSet::from([SubmitAction::Bubble]),
            text: DEFAULT_START.into(),
            animation: Animation::HeadPat,
            mode: Mode::Cafe,
        }
    }
}

impl PromptSubmit {
    pub fn from_value(value: &Value) -> Self {
        let mut settings = Self::deserialize(value).unwrap_or_default();
        // An explicit empty selection silences starts, even if an old key remains.
        if value.get("actions").is_none()
            && let Ok(action) = SubmitAction::deserialize(&value["action"])
        {
            settings.actions = BTreeSet::from([action]);
        }
        let text = settings.text.trim();
        settings.text = if text.is_empty() || text.chars().any(char::is_control) {
            DEFAULT_START.to_owned()
        } else {
            text.chars().take(120).collect()
        };
        settings
    }

    fn response(&self) -> PromptResponse {
        PromptResponse {
            mode: self
                .actions
                .contains(&SubmitAction::Mode)
                .then_some(self.mode),
            animation: self
                .actions
                .contains(&SubmitAction::Animation)
                .then_some(self.animation),
        }
    }
}

// Each actor keeps at most one pending response. A burst of submissions
// cannot restart a one-shot every frame or build up a long animation queue.
#[derive(Default)]
pub struct PromptResponse {
    mode: Option<Mode>,
    animation: Option<Animation>,
}

impl PromptResponse {
    pub fn advance(&mut self, actor: &mut Playback) -> bool {
        if (self.mode.is_none() && self.animation.is_none())
            || matches!(actor.action(), Action::Lift | Action::Jump)
            || (self.animation.is_some() && matches!(actor.action(), Action::React | Action::Skill))
        {
            return false;
        }
        // set_mode resets playback, so always switch first. An unsupported
        // mode leaves the actor in its current mode and still allows animation.
        let changed = self
            .mode
            .take()
            .is_some_and(|mode| actor.mode() != mode && actor.set_mode(mode));
        if let Some(animation) = self.animation.take() {
            actor.event(match animation {
                Animation::HeadPat => Event::HeadPat,
                Animation::Ex => Event::Skill,
            });
        }
        changed
    }
}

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
    fn terminal(&self) -> bool {
        matches!(self.phase, Phase::End | Phase::Interrupt | Phase::Error)
    }

    // Apply the same bound at WM_COPYDATA ingress and while waiting for display.
    pub(super) fn enqueue(self, queue: &mut VecDeque<Self>) -> bool {
        if queue.len() >= 128 {
            if !self.terminal() {
                return false;
            }
            let victim = queue
                .iter()
                .position(|n| matches!(n.phase, Phase::Progress))
                .or_else(|| queue.iter().position(|n| !n.terminal()))
                .unwrap_or(0);
            queue.remove(victim);
        }
        queue.push_back(self);
        true
    }

    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut notice: Self =
            serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).ok()?;
        notice.source = notice.source.trim().chars().take(80).collect();
        notice.text = notice.text.trim().chars().take(1600).collect();
        if notice.text.is_empty() {
            notice.text = match notice.phase {
                // An empty start represents a prompt submission. Explicit text
                // from --notify is a caller-supplied message and stays intact.
                Phase::Start => "",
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
        // Only the last message uses the idle preference. Pending messages
        // advance in order, without waiting through the entire idle duration.
        let duration = if let Some(next) = next {
            match (&self.phase, &next.phase) {
                (Phase::Start, _) | (_, Phase::Start) => 450,
                (Phase::Progress, _) => 800,
                _ => (1000 + self.text.encode_utf16().count() * 8).clamp(1200, 2500) as u128,
            }
        } else if idle_seconds > 0 {
            u128::from(idle_seconds.min(MAX_IDLE_SECONDS)) * 1000
        } else {
            (4500 + self.text.encode_utf16().count() * 24).clamp(5000, 11000) as u128
        };
        elapsed >= duration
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
    glass: Glass,
    contrast: Contrast,
    position: Option<Vec2>,
    ink: [[u8; 3]; 2],
    theme: Option<(Instant, Theme)>,
    codex: Codex,
    predictions: VecDeque<PredictionTurn>,
}

struct PredictionTurn {
    session: String,
    turn: String,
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

    fn is_prediction_turn(&mut self, link: &Link) -> bool {
        if link.turn.is_empty() {
            return link.composer_prediction;
        }
        if self
            .predictions
            .iter()
            .any(|p| p.session == link.session && p.turn == link.turn)
        {
            return true;
        }
        if !link.composer_prediction {
            return false;
        }
        self.predictions.truncate(127);
        self.predictions.push_front(PredictionTurn {
            session: link.session.clone(),
            turn: link.turn.clone(),
        });
        true
    }

    pub fn push(&mut self, notice: Notice) {
        self.receive(notice, &Value::Null, None);
    }

    pub fn receive(
        &mut self,
        mut notice: Notice,
        options: &Value,
        pending: Option<&mut PromptResponse>,
    ) {
        if notice.source == "Codex"
            && let Some(link) = notice.codex.as_ref()
            && self.is_prediction_turn(link)
        {
            return;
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
            let completion = notice.terminal();
            if self
                .codex
                .track(link, completion.then(|| notice.text.clone()))
                && completion
            {
                return;
            }
        }
        // Filter predictions and start transcript tracking before replacing
        // the start bubble. Progress and final replies still need the tracker.
        if matches!(notice.phase, Phase::Start) && notice.text.is_empty() {
            let submit = PromptSubmit::from_value(&options["promptSubmit"]);
            if let Some(pending) = pending {
                *pending = submit.response();
            }
            if !submit.actions.contains(&SubmitAction::Bubble) {
                return;
            }
            notice.text = submit.text;
        }
        notice.enqueue(&mut self.waiting);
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
            self.glass.hide();
            self.position = None;
            self.contrast = Contrast::default();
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
            self.glass.hide();
            self.position = None;
            self.contrast = Contrast::default();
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
        let ink = self.contrast.colors(
            self.position.filter(|_| !layout_changed),
            layout,
            width,
            opacity,
            theme,
        );
        if same_appearance && self.ink == ink {
            if self.position != Some(position) {
                surface.move_to(position);
                self.glass.move_to(position);
                self.position = Some(position);
            }
            return Ok(());
        }
        let tint = if theme.contrast {
            1.0
        } else {
            f32::from(opacity) / 100.0
        };
        let boundary = layout.body_top.min(height) as usize * width as usize;
        let [title_ink, body_ink] = ink;
        if layout_changed {
            surface.set_title(&format!("BA Desktop Pets · Rust Agent\n{body}"));
        }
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
                let background = shape * tint;
                for channel in 0..3 {
                    let base = f32::from(theme.panel[channel]);
                    let line = f32::from(theme.border[channel]) * border;
                    pixel[channel] = ((base * background * (1.0 - border) + line) * (1.0 - ink)
                        + f32::from(letters[channel]) * ink)
                        .round() as u8;
                }
                let alpha = border + background * (1.0 - border);
                pixel[3] = ((ink + alpha * (1.0 - ink)) * 255.0).round() as u8;
            }
        })?;
        self.glass.show(
            surface.window,
            position,
            (width, height),
            scale,
            if theme.contrast || opacity == 100 {
                0
            } else {
                blur
            },
        );
        self.position = Some(position);
        self.ink = ink;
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

#[cfg(test)]
mod tests {
    use super::{Bubbles, Notice, Phase, PromptResponse, adapt};
    use ba_desktop_pets_core::{Action, Event, Mode, Model, Playback};
    use serde_json::{Value, json};

    #[test]
    fn prompt_preferences_only_replace_generated_starts() {
        let mut bubbles = Bubbles::default();
        let options = json!({"promptSubmit":{"text":"  收到啦！  "}});
        for (preset, event) in [
            ("codex", "UserPromptSubmit"),
            ("claude-code", "UserPromptSubmit"),
            ("cursor", "beforeSubmitPrompt"),
        ] {
            let wire = adapt(preset, &json!({"hook_event_name":event})).unwrap();
            bubbles.receive(
                Notice::parse(wire.to_string().as_bytes()).unwrap(),
                &options,
                None,
            );
        }
        let silent = json!({"promptSubmit":{"actions":[]}});
        for phase in ["start", "progress", "end", "interrupt", "error"] {
            let wire = json!({"phase":phase, "text":phase});
            bubbles.receive(
                Notice::parse(wire.to_string().as_bytes()).unwrap(),
                &silent,
                None,
            );
        }
        assert_eq!(
            bubbles.waiting.iter().map(Notice::body).collect::<Vec<_>>(),
            [
                "收到啦！",
                "Claude Code · 收到啦！",
                "Cursor · 收到啦！",
                "start",
                "progress",
                "end",
                "interrupt",
                "error"
            ]
        );
    }

    #[test]
    fn prompt_actions_skip_predictions_and_play_once_in_each_mode() {
        let model = Model::load(include_bytes!("../../../../assets/Reisa.glb")).unwrap();
        let mut player = Playback::new(&model, Mode::Cafe, 42);
        let mut bubbles = Bubbles::default();
        let mut pending = PromptResponse::default();
        let start = || Notice::parse(br#"{"source":"Codex","phase":"start"}"#).unwrap();
        for mode in [Mode::Battle, Mode::Formation, Mode::Cafe] {
            let options =
                json!({"promptSubmit":{"actions":["mode","animation","bubble"],"mode":mode}});
            let prediction = Notice::parse(br#"{"source":"Codex","phase":"start","codex":{"session":"s","turn":"t","transcript":"","composer_prediction":true}}"#).unwrap();
            bubbles.receive(prediction, &options, Some(&mut pending));
            assert!(!pending.advance(&mut player));
            assert_eq!(player.action(), Action::Idle);
            assert_ne!(player.mode(), mode);
            for (animation, clip) in [("headpat", "Cafe_Reaction"), ("ex", "Exs")] {
                let options = json!({"promptSubmit":{"actions":["mode","animation"],"mode":mode,"animation":animation}});
                let changing = player.mode() != mode;
                bubbles.receive(start(), &options, Some(&mut pending));
                assert_eq!(pending.advance(&mut player), changing);
                assert_eq!(player.mode(), mode);
                assert_eq!(player.clip_name(), Some(clip));
                let generation = player.presentation_pose(0.0).generation;
                for _ in 0..1500 {
                    player.tick(0.008);
                }
                assert_eq!(player.action(), Action::Idle);
                assert_eq!(player.presentation_pose(0.0).generation, generation + 1);
                assert_eq!(player.mode(), mode);
            }
        }
        assert!(bubbles.waiting.is_empty());
    }

    #[test]
    fn prompt_actions_are_independent_in_all_eight_combinations() {
        let model = Model::load(include_bytes!("../../../../assets/Reisa.glb")).unwrap();
        for mask in 0..8 {
            let mut player = Playback::new(&model, Mode::Cafe, 42);
            let mut bubbles = Bubbles::default();
            let mut pending = PromptResponse::default();
            let actions: Vec<_> = ["bubble", "animation", "mode"]
                .into_iter()
                .enumerate()
                .filter_map(|(i, name)| (mask & (1 << i) != 0).then_some(name))
                .collect();
            let options = json!({"promptSubmit":{"actions":actions,"text":"出发！","mode":"battle","animation":"ex"}});
            let start = Notice::parse(br#"{"phase":"start"}"#).unwrap();
            bubbles.receive(start, &options, Some(&mut pending));
            assert_eq!(
                bubbles.waiting.pop_front().map(|n| n.text),
                (mask & 1 != 0).then(|| "出发！".to_owned())
            );
            assert_eq!(pending.advance(&mut player), mask & 4 != 0);
            assert_eq!(player.mode() == Mode::Battle, mask & 4 != 0);
            assert_eq!(player.action() == Action::Skill, mask & 2 != 0);
            let pose = player.presentation_pose(0.0);
            assert!(!pending.advance(&mut player));
            assert_eq!(player.presentation_pose(0.0), pose);
        }
    }

    #[test]
    fn missing_mode_or_clip_does_not_cancel_other_responses() {
        let mut bytes = include_bytes!("../../../../assets/Reisa.glb").to_vec();
        let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let chunk = &mut bytes[20..20 + len];
        let mut doc: Value = serde_json::from_slice(chunk).unwrap();
        doc["animations"]
            .as_array_mut()
            .unwrap()
            .retain(|clip| clip["name"].as_str().unwrap().starts_with("Cafe_"));
        let smaller = serde_json::to_vec(&doc).unwrap();
        chunk.fill(b' ');
        chunk[..smaller.len()].copy_from_slice(&smaller);
        let mut player = Playback::new(&Model::load(&bytes).unwrap(), Mode::Cafe, 42);
        let mut bubbles = Bubbles::default();
        let mut pending = PromptResponse::default();
        let mut options =
            json!({"promptSubmit":{"actions":["animation","mode","bubble"],"mode":"battle"}});
        let start = || Notice::parse(br#"{"phase":"start"}"#).unwrap();
        bubbles.receive(start(), &options, Some(&mut pending));
        assert!(!pending.advance(&mut player));
        assert_eq!(player.mode(), Mode::Cafe);
        assert_eq!(player.action(), Action::React);
        let full = Model::load(include_bytes!("../../../../assets/Reisa.glb")).unwrap();
        let mut player = Playback::new(&full, Mode::Cafe, 42);
        player.set_cafe_clips("Cafe_Idle", None, None, &[]);
        options["promptSubmit"]["actions"] = json!(["mode", "bubble", "animation", "bubble"]);
        bubbles.receive(start(), &options, Some(&mut pending));
        assert!(pending.advance(&mut player));
        assert_eq!(player.mode(), Mode::Battle);
        assert_eq!(player.action(), Action::Idle);
        assert_eq!(bubbles.waiting.len(), 2);
    }

    #[test]
    fn submissions_during_drag_and_playback_keep_only_one_deferred_response() {
        let model = Model::load(include_bytes!("../../../../assets/Reisa.glb")).unwrap();
        let mut player = Playback::new(&model, Mode::Cafe, 42);
        let mut bubbles = Bubbles::default();
        let mut pending = PromptResponse::default();
        let options =
            json!({"promptSubmit":{"actions":["mode","animation","bubble"],"mode":"battle"}});
        let start = || Notice::parse(br#"{"phase":"start"}"#).unwrap();
        player.event(Event::Lift);
        bubbles.receive(start(), &options, Some(&mut pending));
        assert!(!pending.advance(&mut player));
        assert_eq!(player.action(), Action::Lift);
        assert_eq!(player.mode(), Mode::Cafe);
        assert_eq!(bubbles.waiting.len(), 1);
        player.event(Event::Drop);
        assert!(pending.advance(&mut player));
        let generation = player.presentation_pose(0.0).generation;
        for _ in 0..4 {
            player.tick(0.008);
            bubbles.receive(start(), &options, Some(&mut pending));
            assert!(!pending.advance(&mut player));
            assert_eq!(player.presentation_pose(0.0).generation, generation);
        }
        for _ in 0..3000 {
            player.tick(0.008);
            assert!(!pending.advance(&mut player));
        }
        assert_eq!(player.presentation_pose(0.0).generation, generation + 3);
        assert_eq!(player.action(), Action::Idle);
        assert_eq!(bubbles.waiting.len(), 5);
    }

    #[test]
    fn full_queue_keeps_terminal_events_in_order() {
        let mut bubbles = Bubbles::default();
        for i in 0..128 {
            bubbles.push(Notice {
                text: i.to_string(),
                phase: if i == 0 {
                    Phase::Start
                } else {
                    Phase::Progress
                },
                ..Notice::preview()
            });
        }
        for phase in [Phase::End, Phase::Interrupt, Phase::Error] {
            bubbles.push(Notice {
                phase,
                ..Notice::preview()
            });
        }
        bubbles.push(Notice::preview());
        assert_eq!(bubbles.waiting.len(), 128);
        assert_eq!(bubbles.waiting[0].text, "0");
        assert_eq!(bubbles.waiting[1].text, "4");
        assert!(matches!(bubbles.waiting[125].phase, Phase::End));
        assert!(matches!(bubbles.waiting[126].phase, Phase::Interrupt));
        assert!(matches!(bubbles.waiting[127].phase, Phase::Error));
    }

    fn send_hook(bubbles: &mut Bubbles, mut event: Value, turn: &str) {
        event["session_id"] = json!("test-session");
        event["turn_id"] = json!(turn);
        let wire = serde_json::to_vec(&adapt("codex", &event).unwrap()).unwrap();
        bubbles.push(Notice::parse(&wire).unwrap());
    }

    #[test]
    fn composer_prediction_events_are_silent() {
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
        assert_eq!(texts, ["任务开始了哦...", "任务已中断。"]);
        bubbles.push(
            Notice::parse(br#"{"source":"Codex","phase":"progress","text":"working"}"#).unwrap(),
        );
        assert_eq!(bubbles.waiting.back().unwrap().body(), "working");
    }

    #[test]
    fn prediction_filter_preserves_ordinary_task_replies() {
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
            ["任务开始了哦...", reply]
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
        assert!(!message.expired(1199, 60, Some(&Notice::preview())));
        assert!(message.expired(1200, 60, Some(&Notice::preview())));
        let start = Notice {
            phase: Phase::Start,
            ..Notice::preview()
        };
        assert!(!start.expired(449, 300, Some(&message)));
        assert!(start.expired(450, 300, Some(&message)));
        assert!(message.expired(450, 300, Some(&start)));
        let progress = Notice {
            phase: Phase::Progress,
            ..Notice::preview()
        };
        assert!(!progress.expired(799, 300, Some(&message)));
        assert!(progress.expired(800, 300, Some(&message)));
        let long = Notice {
            text: "字".repeat(1000),
            ..Notice::preview()
        };
        assert!(!long.expired(10999, 0, None));
        assert!(long.expired(11000, 0, None));
        assert!(!long.expired(2499, 0, Some(&message)));
        assert!(long.expired(2500, 0, Some(&message)));
    }
}
