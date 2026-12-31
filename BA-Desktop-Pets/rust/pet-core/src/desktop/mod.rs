mod autostart;
mod behavior;
mod boundary;
mod bubble_glass;
mod bubble_motion;
mod bubble_text;
mod codex;
mod composition;
mod diagnostics;
mod frame;
mod gui;
mod hint;
mod input;
mod notifications;
mod platform;
mod presets;
mod session;
mod snapshot;
mod storage;

use ba_desktop_pets_core::{
    Action, DesktopView, Environment, Event, Look, Mode, Model, Motion, Outline, Playback,
    Sampling, View, WorkArea,
};
use glam::Vec2;
use gui::Gui;
use notifications::{Bubbles, Hook, Notice, PromptResponse};
use serde_json::{Value, json};
use std::{
    env,
    error::Error,
    fs,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use storage::{MAXIMUM, ModelRow, Profile};
use windows::{
    Win32::{
        Foundation::{HWND, POINT},
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, GetCapture, GetDoubleClickTime, ReleaseCapture, SetCapture,
                VK_LBUTTON, VK_MBUTTON, VK_RBUTTON, VK_RETURN, VK_SPACE,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
type ImportedModel = std::result::Result<(PathBuf, Model), String>;

struct Args {
    data: PathBuf,
    explicit_data: bool,
    models: Option<PathBuf>,
    migrate_from: Option<PathBuf>,
    notify: bool,
    stdin: bool,
    hook: Option<Hook>,
    show: bool,
    diagnostics: bool,
    exit_after: Option<Duration>,
    zoom: Option<f32>,
    mode: Option<Mode>,
    clip: Option<String>,
    sample: Option<f32>,
    snapshot: Option<PathBuf>,
    serial_cpu: bool,
    smooth: bool,
    review: bool,
}

impl Args {
    fn read(root: &Path, preview: bool) -> Result<Self> {
        let mut parsed = Self {
            data: env::var_os("BA_DESKTOP_PETS_DATA_DIR").map_or_else(
                || root.join(if preview { "data-rust-preview" } else { "data" }),
                PathBuf::from,
            ),
            explicit_data: false,
            models: None,
            migrate_from: None,
            notify: false,
            stdin: false,
            hook: None,
            show: false,
            diagnostics: false,
            exit_after: None,
            zoom: None,
            mode: None,
            clip: None,
            sample: None,
            snapshot: None,
            serial_cpu: false,
            smooth: false,
            review: false,
        };
        let mut args = env::args_os().skip(1);
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--data-dir") => {
                    parsed.data =
                        PathBuf::from(args.next().ok_or("--data-dir requires a directory")?);
                    parsed.explicit_data = true;
                }
                Some("--model") => {
                    parsed.models = Some(PathBuf::from(
                        args.next().ok_or("--model requires a GLB file")?,
                    ))
                }
                Some("--settings") => parsed.show = true,
                Some("--diagnostics") => parsed.diagnostics = true,
                Some("--exit-after" | "--duration") => {
                    parsed.review |= arg == "--duration";
                    let value = args
                        .next()
                        .ok_or("--exit-after requires seconds")?
                        .to_string_lossy()
                        .parse::<f64>()?;
                    if !value.is_finite() {
                        return Err("Invalid exit time".into());
                    }
                    parsed.exit_after = Some(Duration::from_secs_f64(value.clamp(1.0, 20.0)));
                }
                Some("--mode") => {
                    parsed.review = true;
                    let value = args
                        .next()
                        .ok_or("--mode requires cafe, battle or formation")?;
                    parsed.mode = Some(serde_json::from_value(json!(value.to_string_lossy()))?);
                }
                Some("--clip") => {
                    parsed.review = true;
                    parsed.clip = Some(
                        args.next()
                            .ok_or("--clip requires a name")?
                            .to_string_lossy()
                            .into_owned(),
                    )
                }
                Some("--sample") => {
                    parsed.review = true;
                    let value = args
                        .next()
                        .ok_or("--sample requires seconds")?
                        .to_string_lossy()
                        .parse::<f32>()?;
                    if !value.is_finite() {
                        return Err("Invalid sample time".into());
                    }
                    parsed.sample = Some(value);
                }
                Some("--snapshot") => {
                    parsed.snapshot = Some(PathBuf::from(
                        args.next().ok_or("--snapshot requires an output path")?,
                    ))
                }
                Some("--smooth") => parsed.smooth = true,
                Some("--serial-cpu") => parsed.serial_cpu = true,
                Some("--zoom") => {
                    let value = args
                        .next()
                        .ok_or("--zoom requires a numeric scale")?
                        .to_string_lossy()
                        .parse::<f32>()?;
                    if !value.is_finite() {
                        return Err("Invalid model zoom".into());
                    }
                    parsed.zoom = Some(value.clamp(0.45, 1.65));
                }
                Some("--notify") => parsed.notify = true,
                Some("--stdin") => parsed.stdin = true,
                Some("--codex-hook") => parsed.hook = Some(Hook::Codex),
                Some("--codex-notify") => {
                    let details = args
                        .next()
                        .ok_or("--codex-notify requires a completion event")?;
                    parsed.hook = Some(Hook::CodexNotify(
                        details.into_string().map_err(|_| "Invalid event text")?,
                    ));
                }
                Some("--agent-hook") => {
                    let preset = args
                        .next()
                        .and_then(|arg| arg.into_string().ok())
                        .ok_or("--agent-hook requires a preset")?;
                    if !matches!(preset.as_str(), "claude-code" | "cursor") {
                        return Err("Unknown Agent hook".into());
                    }
                    parsed.hook = Some(Hook::Agent(preset));
                }
                Some("--migrate-from") => {
                    parsed.migrate_from = Some(PathBuf::from(
                        args.next()
                            .ok_or("--migrate-from requires the v1.1.17 data directory")?,
                    ))
                }
                _ => return Err(format!("暂不支持参数 {}", arg.to_string_lossy()).into()),
            }
        }
        Ok(parsed)
    }
}

#[derive(Clone, Copy)]
struct Press {
    from: Vec2,
    last: Vec2,
    anchor: Vec2,
    moved: bool,
    button: u32,
    physical: bool,
}

impl Press {
    fn held(self) -> bool {
        let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
        let key = match (self.button, swapped) {
            (WM_LBUTTONDOWN, false) | (WM_RBUTTONDOWN, true) => VK_LBUTTON,
            (WM_RBUTTONDOWN, false) | (WM_LBUTTONDOWN, true) => VK_RBUTTON,
            _ => VK_MBUTTON,
        };
        key_down(key.0 as i32)
    }
}

#[derive(Default)]
struct ClickSequence {
    count: u8,
    first: Option<(Instant, Vec2)>,
}

impl ClickSequence {
    fn release(&mut self, position: Vec2) -> Option<Event> {
        let now = Instant::now();
        let timeout = if self.count == 2 {
            1200
        } else {
            (unsafe { GetDoubleClickTime() }) as u128
        };
        let distance = unsafe {
            Vec2::new(
                GetSystemMetrics(SM_CXDOUBLECLK) as f32,
                GetSystemMetrics(SM_CYDOUBLECLK) as f32,
            )
        };
        let same = self.first.is_some_and(|(first, point)| {
            now.duration_since(first).as_millis() <= timeout
                && (point - position).abs().cmple(distance).all()
        });
        if !same {
            self.first = Some((now, position));
            self.count = 1;
            return Some(Event::Click);
        }
        if self.count == 1 {
            self.count = 2;
            Some(Event::Skill)
        } else {
            *self = Self::default();
            Some(Event::CycleMode)
        }
    }
}

struct Actor {
    id: String,
    frames: frame::Frames,
    sampling: Option<frame::EffectiveSampling>,
    motion: Motion,
    body_width_ratio: f32,
    playback: Playback,
    prompt_response: PromptResponse,
    compositor: Option<composition::Presenter>,
    surface: platform::Surface,
    gaze_height: Option<f32>,
    presented: u64,
    bubble_target: Option<bubble_motion::Target>,
    placement: boundary::PresentationPlacement,
    surface_crop: Option<frame::SurfaceCrop>,
    behavior: Option<behavior::Behavior>,
    press: Option<Press>,
    clicks: ClickSequence,
}

impl Actor {
    fn load(
        row: &ModelRow,
        model: Model,
        position: Vec2,
        seed: u64,
        serial_cpu: bool,
        data: Option<&Path>,
    ) -> Result<Self> {
        let mut playback = Playback::new(&model, row.mode, seed);
        let mut motion = Motion::new(position, seed).with_model_bounds(&model);
        motion.zoom = row.zoom.clamp(0.45, 1.65);
        let mut behavior =
            data.and_then(|data| behavior::Behavior::new(data, &row.path, &playback).ok());
        if let Some(behavior) = &mut behavior {
            behavior.poll(&mut playback, &mut motion);
        }
        motion.measure_placement(&model, &playback);
        let dcomp = !serial_cpu && env::var("BA_DESKTOP_PETS_BACKEND").as_deref() == Ok("dcomp");
        let (surface, compositor) = match dcomp.then(|| composition::Presenter::new(&row.name)) {
            Some(Ok((surface, presenter))) => (surface, Some(presenter)),
            _ => (platform::Surface::new(&row.name)?, None),
        };
        let device = compositor.as_ref().map(composition::Presenter::device);
        Ok(Self {
            id: row.id.clone(),
            body_width_ratio: model.body_width_ratio(),
            gaze_height: model.gaze_height(),
            frames: frame::Frames::new(model, serial_cpu, device)?,
            sampling: None,
            motion,
            playback,
            prompt_response: PromptResponse::default(),
            surface,
            compositor,
            presented: 0,
            bubble_target: None,
            placement: boundary::PresentationPlacement::default(),
            surface_crop: None,
            behavior,
            press: None,
            clicks: ClickSequence::default(),
        })
    }

    fn fallback(&mut self) -> Result<()> {
        if let Some(compositor) = self.compositor.take() {
            let fresh = platform::Surface::new(&compositor.title)?;
            self.frames.stop_sharing();
            unsafe {
                if GetCapture() == self.surface.window {
                    SetCapture(fresh.window);
                }
            }
            drop(compositor);
            self.surface = fresh;
        }
        Ok(())
    }

    fn side(&self) -> u32 {
        (256.0 * self.motion.zoom * self.surface.scale())
            .round()
            .clamp(16.0, 1024.0) as u32
    }

    fn radius(&self, areas: &[WorkArea]) -> f32 {
        DesktopView::new(areas, self.motion.position, self.motion.zoom)
            .map_or(self.side() as f32 * 0.26, |view| {
                0.5 * view.body_width(self.body_width_ratio)
            })
    }

    fn draw(
        &mut self,
        sampling: Sampling,
        outline: Outline,
        areas: &[WorkArea],
        limits: &[WorkArea],
        time_ahead: f32,
        paused: bool,
    ) -> Result<bool> {
        let action = self.playback.action();
        let paused = paused && action != Action::Jump;
        let time_ahead = if paused { 0.0 } else { time_ahead };
        let retreat = self.playback.retreat_progress(time_ahead);
        let yaw = if action == Action::Victory && !self.playback.inspecting() {
            0.0
        } else if retreat.is_some() {
            self.motion.display_yaw() + std::f32::consts::PI
        } else {
            self.motion.display_yaw()
        };
        let position = self.placement.anchor(
            limits,
            &self.motion,
            &self.playback,
            self.motion.render_position(time_ahead),
            yaw,
        );
        let desktop = DesktopView::new(areas, position, self.motion.zoom);
        let side = desktop.map_or(self.side(), DesktopView::surface_size);
        let pose = self.playback.presentation_pose(time_ahead);
        let view = View {
            yaw,
            pitch: self.motion.pitch - 5.0_f32.to_radians(),
            sampling,
            outline,
            desktop,
        };
        if let Some(painted) = self.frames.step(frame::Request {
            view,
            pose,
            paused,
            side,
            anchor: position,
            manual_placement: self.motion.manual_placement_yaw().is_some(),
            retreat: if self.playback.inspecting() {
                0.0
            } else {
                retreat.unwrap_or(0.0)
            },
        })? {
            let frame::Painted {
                request,
                pixels,
                shared,
                region,
                sampling,
            } = painted;
            if shared.is_none() {
                self.fallback()?;
            }
            let base = Vec2::new(request.side as f32 * 0.5, request.side as f32 * 0.95);
            let origin = request.view.desktop.map_or_else(
                || (request.anchor - base).round(),
                |view| view.surface_origin(request.side),
            ) + region.projection.offset;
            let width = region.width as usize;
            let packed_origin = origin + region.origin.as_vec2();
            let mut min = Vec2::splat(f32::INFINITY);
            let mut max = Vec2::splat(f32::NEG_INFINITY);
            let mut silhouette_bottom = None;
            let mut previous_row = 0;
            let mut body_row_group = false;
            let coverage = composition::Coverage {
                pixels: &pixels,
                width,
            };
            let mut include = |(y, left, right, substantial): (usize, usize, usize, bool)| {
                if y > previous_row + 8 {
                    body_row_group = false;
                }
                body_row_group |= substantial;
                if body_row_group {
                    silhouette_bottom = Some(y as f32 + 1.0);
                }
                previous_row = y + 1;
                min = min.min(Vec2::new(left as f32, y as f32));
                max = max.max(Vec2::new(right as f32, y as f32 + 1.0));
            };
            if shared.is_some() {
                coverage.body_rows().for_each(include);
            } else {
                for (y, row) in pixels.chunks_exact(width * 4).enumerate() {
                    let mut row = row.chunks_exact(4);
                    if let Some(left) = row.position(|pixel| pixel[3] >= 16) {
                        let substantial =
                            row.clone().filter(|pixel| pixel[3] >= 16).nth(2).is_some();
                        let right = row
                            .rposition(|pixel| pixel[3] >= 16)
                            .map_or(left + 1, |right| left + 2 + right);
                        include((y, left, right, substantial));
                    }
                }
            }
            if min.is_finite() {
                let anchor = request.anchor.round();
                let mut silhouette = WorkArea { min, max };
                const FRAGMENT_GAP: f32 = 8.0;
                if let Some(bottom) =
                    silhouette_bottom.filter(|&bottom| max.y - bottom > FRAGMENT_GAP)
                {
                    silhouette.max.y = bottom;
                }
                if let Some(area) = nearest_work_area(limits, request.anchor)
                    && (packed_origin.x + min.x < area.min.x
                        || packed_origin.x + max.x > area.max.x)
                {
                    let (left, right) = if shared.is_some() {
                        coverage.supported_columns(WorkArea { min, max })
                    } else {
                        boundary::supported_columns(&pixels, width, WorkArea { min, max })
                    };
                    if left - min.x > FRAGMENT_GAP {
                        silhouette.min.x = left;
                    }
                    if max.x - right > FRAGMENT_GAP {
                        silhouette.max.x = right;
                    }
                }
                let body = WorkArea {
                    min: packed_origin + silhouette.min,
                    max: packed_origin + silhouette.max,
                };
                let mut placement = if request.manual_placement {
                    boundary::Placement::default()
                } else {
                    boundary::fit(limits, body, anchor)
                };
                if request.retreat > 0.0 {
                    let screen_top =
                        nearest_work_area(areas, request.anchor).map_or(0.0, |a| a.min.y);
                    let travel = (packed_origin.y + max.y - screen_top + 20.0).max(0.0);
                    placement.shift.y -= request.retreat * request.retreat * travel;
                }
                let image_origin = placement.map(origin, anchor) - anchor;
                let min = min + region.origin.as_vec2();
                let max = max + region.origin.as_vec2();
                let crop = frame::SurfaceCrop::fit(
                    self.surface_crop,
                    (image_origin + min * placement.scale).floor().as_ivec2(),
                    (image_origin + max * placement.scale).ceil().as_ivec2(),
                );
                self.surface_crop = Some(crop);
                let top_left = anchor + crop.origin.as_vec2();
                if let Some(image) = shared {
                    // A fit-to-screen resample changes edge alpha. Use the exact
                    // CPU interpolator on the layered path for oversized actors.
                    let offset = image_origin.round().as_ivec2() + region.origin - crop.origin;
                    if placement.scale != 1.0
                        || self
                            .compositor
                            .as_mut()
                            .unwrap()
                            .present(
                                &mut self.surface,
                                &image,
                                coverage,
                                crop,
                                top_left.as_ivec2(),
                                offset,
                                limits,
                            )
                            .inspect_err(|err| eprintln!("DirectComposition present: {err}"))
                            .is_err()
                    {
                        // Keep the previous surface and capture alive until
                        // the worker has supplied a complete layered frame.
                        self.frames.stop_sharing();
                        self.frames.recycle(pixels);
                        return Ok(false);
                    }
                } else if placement.scale == 1.0 {
                    let origin = image_origin.round().as_ivec2() + region.origin;
                    self.surface.paint_region(
                        crop.size.x as u32,
                        crop.size.y as u32,
                        top_left,
                        255,
                        HWND_TOPMOST,
                        |output, previous| {
                            Some(crop.update_packed(
                                &pixels, width, origin, output, previous, top_left, limits,
                            ))
                        },
                    )?;
                } else {
                    self.surface.paint_at(
                        crop.size.x as u32,
                        crop.size.y as u32,
                        top_left,
                        |output| {
                            crop.copy_scaled(
                                &pixels,
                                &region,
                                image_origin,
                                placement.scale,
                                output,
                            );
                            boundary::crop_to_screens(
                                output,
                                WorkArea {
                                    min: top_left,
                                    max: top_left + crop.size.as_vec2(),
                                },
                                limits,
                            );
                        },
                    )?;
                }
                // Match the frame actually presented, not the next simulation step.
                self.bubble_target = Some(bubble_motion::Target {
                    window: self.surface.window.0 as usize,
                    side: request.side,
                    anchor,
                    bounds: WorkArea {
                        min: placement.map(body.min, anchor),
                        max: placement.map(body.max, anchor),
                    },
                });
                self.presented += 1;
            } else {
                self.bubble_target = None;
                self.surface.hide();
            }
            self.frames.recycle(pixels);
            return Ok(self.sampling.replace(sampling) != Some(sampling));
        }
        Ok(false)
    }

    fn move_press(&mut self, cursor: Vec2, limits: &[WorkArea]) {
        let Some(press) = &mut self.press else { return };
        let first_move = !press.moved;
        if !press.moved && cursor.distance_squared(press.from) > 16.0 {
            press.moved = true;
            if press.button == WM_LBUTTONDOWN {
                self.motion.drag_start(&mut self.playback);
            }
        }
        if press.moved && cursor != press.last {
            if press.button == WM_LBUTTONDOWN {
                let (anchor, from) = if first_move {
                    (press.anchor, press.from)
                } else {
                    (self.motion.position, press.last)
                };
                let desired = anchor + cursor - from;
                let position = boundary::drag_anchor(limits, desired, |anchor| {
                    self.motion.placement_outline(anchor, &self.playback, 0.0)
                });
                self.motion.screen_scale(platform::monitor_scale(position));
                self.motion.drag_to(position);
            } else if self.motion.rotate((cursor - press.last) * 0.013) {
                self.motion.manual_rotation(true, &mut self.playback);
            }
        }
        press.last = cursor;
    }

    fn options(&mut self, options: &Value) {
        self.motion.follow_settings(
            flag(options, "follow"),
            number(options, "followNear", 1.0),
            number(options, "followFar", 5.0),
        );
        let prefs = &mut self.motion.settings;
        prefs.wandering = flag(options, "wandering");
        prefs.battle_walking = flag(options, "battleWalking");
        prefs.right_drag_rotation = flag(options, "rightDragRotation");
        prefs.look = if !flag(options, "cafeTracking") {
            Look::Off
        } else if options["cafeLookMode"] == "smooth" {
            Look::Smooth
        } else {
            Look::Threshold
        };
        prefs.idle_seconds = number(options, "idleSeconds", 30.0);
        prefs.input_seconds = number(options, "activeSeconds", 5.0);
        prefs.walk_interval = number(options, "moveInterval", 10.0);
        prefs.walk_distance = number(options, "moveBodies", 5.0);
        prefs.battle_skill_probability =
            number(options, "skillProbability", 1.0).clamp(0.0, 100.0) / 100.0;
        prefs.battle_look = flag(options, "look");
        prefs.battle_click_probability =
            number(options, "clickProbability", 50.0).clamp(0.0, 100.0) / 100.0;
        prefs.walk_time_jitter = number(options, "walkTimeJitter", 50.0).clamp(0.0, 50.0) / 100.0;
        prefs.walk_distance_jitter =
            number(options, "walkDistanceJitter", 50.0).clamp(0.0, 50.0) / 100.0;
        self.playback
            .keyboard_idle(number(options, "keyboardIdle", 10.0));
        self.motion
            .inspection(flag(options, "inspectionMode"), &mut self.playback);
    }
}

struct Desktop {
    host: HWND,
    gui: Option<Gui>,
    gui_path: PathBuf,
    profile: Profile,
    profile_path: PathBuf,
    saved_profile: Option<Vec<u8>>,
    save_error: Option<String>,
    imports: Option<Receiver<ImportedModel>>,
    bubbles: Bubbles,
    hint: Option<hint::MenuHint>,
    models: PathBuf,
    default_models: PathBuf,
    preview: bool,
    actors: Vec<Actor>,
    areas: Vec<WorkArea>,
    limits: Vec<WorkArea>,
    windows: Vec<(HWND, WorkArea)>,
    last_window_refresh: Instant,
    status: String,
    active_since_input: f32,
    last_frame: Instant,
    motion_time: f32,
    reload_down: bool,
    mouse_down: bool,
    click_choice: usize,
    saved_at: Instant,
    menu_open: bool,
    quick_window: Option<HWND>,
    full_window: Option<HWND>,
    depth_order: Vec<usize>,
    listening: bool,
    raw_input: bool,
    diagnostics: Option<diagnostics::Diagnostics>,
    serial_cpu: bool,
    smooth: bool,
    review: bool,
}

impl Desktop {
    fn update_displays(&mut self) {
        self.areas = platform::work_areas();
        self.limits = visible_areas(&self.areas);
        for actor in &mut self.actors {
            actor.placement = boundary::PresentationPlacement::default();
        }
    }

    fn tick(&mut self) -> Result<()> {
        let now = Instant::now();
        if self.gui.as_mut().is_some_and(Gui::closed) {
            self.gui = None;
            self.quick_window = None;
            self.full_window = None;
            self.menu_open = false;
            for actor in &mut self.actors {
                actor.motion.menu(false);
            }
        }
        if session::paused() {
            self.last_frame = now;
            self.motion_time = 0.0;
            let _ = input::take();
            if self.listening {
                input::configure(self.host, false);
                self.listening = false;
                self.raw_input = false;
            }
            return Ok(());
        }
        self.poll_import()?;
        let dt = now.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;
        if let Some(diagnostics) = &mut self.diagnostics {
            diagnostics.phase("scene tick");
            let counts: Vec<_> = self.actors.iter().map(|actor| actor.presented).collect();
            diagnostics.frame(dt, &counts);
        }
        const MOTION_STEP: f32 = 1.0 / 125.0;
        self.motion_time += dt.min(0.1);
        let steps = (self.motion_time / MOTION_STEP) as usize;
        self.motion_time -= steps as f32 * MOTION_STEP;
        if let Some(window) = self.quick_window {
            let open = unsafe { IsWindowVisible(window) }.as_bool();
            if open != self.menu_open {
                self.menu_open = open;
                for actor in &mut self.actors {
                    actor.motion.menu(open);
                }
            }
        }
        let idle = platform::input_idle();
        if idle > 3.0 {
            self.active_since_input = 0.0;
        } else {
            self.active_since_input += dt;
        }
        let cursor = platform::cursor();
        for index in 0..self.actors.len() {
            if let Some(press) = self.actors[index].press {
                // A non-activating window can miss the release outside its visible pixels.
                if press.held() {
                    self.actors[index].move_press(cursor, &self.limits);
                } else if (press.physical || press.moved)
                    && let Err(error) = self.finish_press(index, WM_CANCELMODE, cursor)
                {
                    self.status = error.to_string();
                }
            }
        }
        for notice in platform::take_notices() {
            let pending = self
                .actors
                .first_mut()
                .map(|actor| &mut actor.prompt_response);
            self.bubbles.receive(notice, &self.profile.options, pending);
        }
        if let Some(actor) = self.actors.first_mut()
            && actor.press.is_none()
            && !self.menu_open
            && actor.prompt_response.advance(&mut actor.playback)
        {
            self.save_profile();
            self.publish()?;
        }
        let battle = self
            .actors
            .iter()
            .any(|actor| actor.playback.mode() == Mode::Battle);
        if battle != self.listening {
            self.raw_input = battle && input::configure(self.host, true);
            if !battle {
                input::configure(self.host, false);
            }
            self.listening = battle;
        }
        let raw = input::take();
        let mut closed = false;
        if battle && now.duration_since(self.last_window_refresh) >= Duration::from_millis(250) {
            self.last_window_refresh = now;
            closed = self
                .windows
                .iter()
                .any(|(window, _)| !unsafe { IsWindow(Some(*window)) }.as_bool());
            let mut ignore = vec![std::process::id()];
            if let Some(gui) = &self.gui {
                ignore.push(gui.pid());
            }
            self.windows = platform::desktop_windows(&ignore);
        }
        let windows: Vec<_> = self.windows.iter().map(|(_, bounds)| *bounds).collect();
        let mouse_down = battle && !self.raw_input && key_down(VK_LBUTTON.0 as i32);
        let released =
            raw.released || (std::mem::replace(&mut self.mouse_down, mouse_down) && !mouse_down);
        if battle && released && !self.menu_open {
            let window = unsafe {
                WindowFromPoint(POINT {
                    x: cursor.x as i32,
                    y: cursor.y as i32,
                })
            };
            let mut owner = 0;
            unsafe {
                GetWindowThreadProcessId(window, Some(&mut owner));
            }
            if owner != std::process::id() && self.gui.as_ref().is_none_or(|gui| gui.pid() != owner)
            {
                let mut candidates: Vec<_> = self
                    .actors
                    .iter_mut()
                    .filter(|actor| actor.playback.mode() == Mode::Battle)
                    .collect();
                self.click_choice = self
                    .click_choice
                    .wrapping_mul(1664525)
                    .wrapping_add(1013904223);
                let index = self.click_choice % candidates.len();
                let actor = &mut candidates[index];
                actor.motion.battle_click(cursor, &mut actor.playback);
            }
        }
        let peers: Vec<_> = self
            .actors
            .iter()
            .map(|actor| actor.motion.obstacle(actor.radius(&self.areas)))
            .collect();
        let mut reload = battle
            && !self.raw_input
            && [VK_RETURN.0 as i32, 0xbe, 0x6e, 0xba]
                .into_iter()
                .any(key_down);
        let attack =
            battle && !self.raw_input && (key_down(VK_SPACE.0 as i32) || (8..=0xfe).any(key_down));
        let reload_pressed = raw.reload || (reload && !self.reload_down);
        std::mem::swap(&mut self.reload_down, &mut reload);
        let (sampling, outline) = visuals(&self.profile.options);
        let mut sampling_changed = false;
        let mut obstacles = Vec::with_capacity(peers.len().saturating_sub(1));
        for (index, actor) in self.actors.iter_mut().enumerate() {
            actor.motion.screen_scale(actor.surface.scale());
            let view = DesktopView::new(&self.areas, actor.motion.position, actor.motion.zoom);
            actor.motion.desktop_view(view);
            if let Some(behavior) = &mut actor.behavior {
                behavior.poll(&mut actor.playback, &mut actor.motion);
            }
            obstacles.clear();
            obstacles.extend_from_slice(&peers[..index]);
            obstacles.extend_from_slice(&peers[index + 1..]);
            let env = Environment {
                cursor,
                eyes: view
                    .zip(actor.gaze_height)
                    .map(|(view, height)| view.screen_at_height(actor.motion.position, height)),
                idle,
                active: self.active_since_input,
                areas: &self.areas,
                windows: &windows,
                peers: &obstacles,
            };
            if !self.menu_open {
                if reload_pressed {
                    actor.playback.event(Event::Reload);
                }
                if self.raw_input {
                    actor.playback.event(Event::Attack(false));
                }
                actor.playback.event(Event::Attack(attack || raw.key));
            }
            if closed {
                actor.playback.event(Event::Victory);
            }
            let body = 2.0 * peers[index].radius;
            for _ in 0..steps {
                actor
                    .motion
                    .tick(MOTION_STEP, body, &env, &mut actor.playback);
            }
            if actor.draw(
                sampling,
                outline,
                &self.areas,
                &self.limits,
                self.motion_time,
                self.menu_open,
            )? {
                if let (Some(log), Some(actual)) = (&mut self.diagnostics, actor.sampling) {
                    log.renderer(actual.renderer, actual.samples);
                }
                sampling_changed = true;
            }
        }
        if !self.menu_open {
            let mut ordered: Vec<_> = self.actors.iter().collect();
            ordered
                .sort_by(|left, right| left.motion.position.y.total_cmp(&right.motion.position.y));
            let sequence = ordered.iter().map(|actor| actor.surface.window.0 as usize);
            let foreground = unsafe { GetForegroundWindow() };
            let covered = ordered
                .iter()
                .any(|actor| platform::behind_foreground(actor.surface.window, foreground));
            if sequence.ne(self.depth_order.iter().copied()) || covered {
                self.depth_order.clear();
                for actor in ordered {
                    actor.surface.raise();
                    self.depth_order.push(actor.surface.window.0 as usize);
                }
            }
        }
        if sampling_changed {
            self.publish()?;
        }
        let speaker = self.actors.first().and_then(|actor| {
            let row = self
                .profile
                .characters
                .iter()
                .find(|row| row.id == actor.id)?;
            Some((
                row.name.as_str(),
                actor.bubble_target?,
                actor.surface.scale(),
            ))
        });
        let opacity = self.profile.options["bubbleOpacity"]
            .as_u64()
            .unwrap_or(88)
            .min(100) as u8;
        let blur = self.profile.options["bubbleBlur"]
            .as_u64()
            .unwrap_or(8)
            .min(24) as u8;
        let idle_seconds = self.profile.options["bubbleIdleSeconds"]
            .as_u64()
            .unwrap_or(0)
            .min(notifications::MAX_IDLE_SECONDS);
        self.bubbles
            .paint(speaker, &self.areas, opacity, blur, idle_seconds)?;
        self.paint_hint()?;
        if !self.actors.is_empty() {
            platform::finish_frame();
        }
        if now.duration_since(self.saved_at).as_secs() >= 5 {
            if self.save_profile() {
                let _ = self.publish();
            }
            self.saved_at = now;
        }
        Ok(())
    }

    fn paint_hint(&mut self) -> Result<()> {
        if self.review || flag(&self.profile.options, "menuHintDismissed") {
            self.hint = None;
            return Ok(());
        }
        let Some(actor) = self.actors.first() else {
            self.hint = None;
            return Ok(());
        };
        if let Some(target) = actor.bubble_target {
            hint::MenuHint::show(
                &mut self.hint,
                target.bounds,
                &self.areas,
                actor.surface.scale(),
                self.bubbles.theme(),
            )?;
        }
        Ok(())
    }

    fn capture_actor_state(&mut self) {
        for actor in &self.actors {
            if let Some(row) = self
                .profile
                .characters
                .iter_mut()
                .find(|row| row.id == actor.id)
            {
                row.position = Some(actor.motion.position.to_array());
                row.mode = actor.playback.mode();
                row.zoom = actor.motion.zoom;
            }
        }
    }

    fn persist(&mut self) -> Result<()> {
        if self.review {
            return Ok(());
        }
        self.capture_actor_state();
        let data = self
            .profile
            .encode((!self.preview).then_some(self.default_models.as_path()))?;
        if self.saved_profile.as_ref() != Some(&data) || !self.profile_path.is_file() {
            storage::write_profile(&self.profile_path, &data)?;
            self.saved_profile = Some(data);
        }
        Ok(())
    }

    fn save_profile(&mut self) -> bool {
        let error = self
            .persist()
            .err()
            .map(|error| format!("保存资料失败，将自动重试。{error}"));
        let changed = self.save_error != error;
        self.save_error = error;
        changed
    }

    fn add_actor(&mut self, index: usize, model: Option<Model>) -> Result<()> {
        let row = &self.profile.characters[index];
        let model = match model {
            Some(model) => model,
            None => read_model(&row.path)?,
        };
        let seed = ((index + 1) as u64).wrapping_mul(0x1000_0000_01b3);
        let start = self.areas.first().map_or(Vec2::new(620.0, 580.0), |area| {
            area.min + (area.max - area.min) * Vec2::new(0.72, 0.83)
        });
        let position = row
            .position
            .map(Vec2::from)
            .filter(|p| p.is_finite() && self.areas.iter().any(|a| a.contains(*p)))
            .unwrap_or(start - Vec2::new(self.actors.len() as f32 * 160.0, 0.0));
        let data = (!self.review).then(|| self.profile_path.parent()).flatten();
        let mut actor = Actor::load(row, model, position, seed, self.serial_cpu, data)?;
        actor
            .motion
            .desktop_view(DesktopView::new(&self.areas, position, actor.motion.zoom));
        actor.options(&self.profile.options);
        if self.smooth && actor.motion.settings.look != Look::Off {
            actor.motion.settings.look = Look::Smooth;
        }
        actor.motion.menu(self.menu_open);
        let (sampling, outline) = visuals(&self.profile.options);
        actor.draw(
            sampling,
            outline,
            &self.areas,
            &self.limits,
            0.0,
            self.menu_open,
        )?;
        self.actors.push(actor);
        if !self.profile.characters[index].active {
            self.profile.characters[index].activation_order = self.profile.next_activation();
            self.profile.characters[index].active = true;
        }
        Ok(())
    }

    fn toggle(&mut self, index: usize, active: bool) -> Result<()> {
        if self.profile.characters[index].active == active {
            return Ok(());
        }
        if active {
            if self.actors.len() >= MAXIMUM {
                return Err("最多同时显示 5 个角色".into());
            }
            self.add_actor(index, None)
        } else {
            self.capture_actor_state();
            self.actors
                .retain(|actor| actor.id != self.profile.characters[index].id);
            self.profile.characters[index].active = false;
            self.profile.characters[index].activation_order = 0;
            Ok(())
        }
    }

    fn import(&mut self, path: &Path) -> Result<()> {
        let (destination, model) = Self::prepare_import(&self.models, path)?;
        self.finish_import(destination, model)
    }

    fn prepare_import(folder: &Path, path: &Path) -> Result<(PathBuf, Model)> {
        if !storage::is_glb(path) {
            return Err("请选择 GLB 模型".into());
        }
        let data = fs::read(path)?;
        let model = validate_model(&data)?;
        let destination = storage::import(folder, path, &data)?;
        Ok((destination, model))
    }

    fn finish_import(&mut self, destination: PathBuf, model: Model) -> Result<()> {
        if !self.profile.removed_bundled_models.is_empty()
            && let Some(asset) = storage::bundled_model(&destination)
        {
            self.profile
                .removed_bundled_models
                .retain(|name| name != asset);
        }
        let index = self.profile.add(destination, false);
        self.profile
            .selected
            .clone_from(&self.profile.characters[index].id);
        if self.actors.len() < MAXIMUM && !self.profile.characters[index].active {
            self.add_actor(index, Some(model))?;
        }
        Ok(())
    }

    fn start_import(&mut self) -> Result<()> {
        let (sender, results) = mpsc::sync_channel(1);
        let folder = self.models.clone();
        let owner = self.full_window.unwrap_or(self.host).0 as usize;
        thread::Builder::new()
            .name("BA Desktop Pets model import".into())
            .spawn(move || {
                for path in platform::choose_models(HWND(owner as *mut _)) {
                    let result = Self::prepare_import(&folder, &path)
                        .map_err(|error| format!("{}：{error}", path.display()));
                    if sender.send(result).is_err() {
                        break;
                    }
                }
            })?;
        self.imports = Some(results);
        Ok(())
    }

    fn poll_import(&mut self) -> Result<()> {
        let Some(results) = &self.imports else {
            return Ok(());
        };
        match results.try_recv() {
            Ok(result) => {
                let result = result.and_then(|(path, model)| {
                    self.finish_import(path, model)
                        .map_err(|error| error.to_string())
                });
                if let Err(error) = result {
                    self.status = error;
                }
                self.save_profile();
                self.publish()?;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.imports = None;
                self.publish()?;
            }
        }
        Ok(())
    }

    fn relocate(&mut self, folder: PathBuf) -> Result<()> {
        if folder == self.models {
            return Ok(());
        }
        if self.models.is_dir() {
            self.profile.scan(&self.models)?;
        }
        let paths = self.profile.copy_model_paths(&folder)?;
        let previous_paths: Vec<_> = self
            .profile
            .characters
            .iter_mut()
            .zip(paths)
            .map(|(row, path)| std::mem::replace(&mut row.path, path))
            .collect();
        let previous = self.profile.models_directory.take();
        self.profile.models_directory = (folder != self.default_models).then_some(folder.clone());
        if let Err(error) = self.persist() {
            self.profile.models_directory = previous;
            for (row, path) in self.profile.characters.iter_mut().zip(previous_paths) {
                row.path = path;
            }
            return Err(error);
        }
        self.models = folder;
        self.profile.scan(&self.models)?;
        Ok(())
    }

    fn ensure_gui(&mut self) -> Result<()> {
        if self.gui.as_mut().is_some_and(Gui::closed) {
            self.gui = None;
        }
        if self.gui.is_none() {
            self.gui = Some(Gui::start(&self.gui_path, self.host)?);
        }
        Ok(())
    }

    fn prepare_menus(&mut self) -> Result<()> {
        self.ensure_gui()?;
        self.publish()?;
        if let Some(gui) = &self.gui {
            gui.send(&json!({"type":"prepare_menus"}))?;
        }
        Ok(())
    }

    fn show(&mut self, surface: &str) -> Result<()> {
        self.ensure_gui()?;
        if !flag(&self.profile.options, "menuHintDismissed") {
            self.profile.options["menuHintDismissed"] = json!(true);
            self.hint = None;
            self.save_profile();
        }
        self.publish()?;
        let position = platform::cursor();
        if let Some(gui) = &mut self.gui {
            gui.allow_activation();
            gui.send(&json!({"type":"show", "surface":surface, "x":position.x as i32, "y":position.y as i32, "toggle":true}))?;
        }
        Ok(())
    }

    fn publish(&mut self) -> Result<()> {
        let Some(gui) = &mut self.gui else {
            return Ok(());
        };
        let row = self
            .profile
            .characters
            .iter()
            .find(|row| row.id == self.profile.selected);
        let actor = self
            .actors
            .iter()
            .find(|actor| actor.id == self.profile.selected);
        let active_name = actor
            .or_else(|| self.actors.first())
            .and_then(|actor| {
                self.profile
                    .characters
                    .iter()
                    .find(|row| row.id == actor.id)
            })
            .map(|row| row.name.as_str());
        let mut value = self.profile.options.clone();
        value["mode"] = serde_json::to_value(row.map_or(Mode::Cafe, |row| row.mode))?;
        let characters: Vec<_> = self.profile.characters.iter().map(|row| json!({"id":row.id,"name":row.name,
            "mode":row.mode,"active":row.active,"available":row.path.is_file(),"ready":self.actors.iter().any(|actor| actor.id == row.id),
            "managed":storage::owns(&self.models, &row.path)})).collect();
        let (startup_available, startup_enabled) = autostart::available_and_enabled(self.preview);
        let state = json!({"name":row.map_or("桌面角色", |row| row.name.as_str()),"activeCount":self.profile.active(),
            "buildSource":env!("BA_DESKTOP_PETS_BUILD_SOURCE"),
            "busy":self.imports.is_some(),
            "activeModelName":active_name,
            "maximum":MAXIMUM,"characters":characters,"selectedId":self.profile.selected,"value":value,
            "battleAvailable":actor.is_some_and(|actor| actor.playback.supports(Mode::Battle)),
            "formationAvailable":actor.is_some_and(|actor| actor.playback.supports(Mode::Formation)),
            "canFollow":actor.is_some_and(|actor| actor.playback.can_walk()),
            "modelsDirectory":self.models,"modelsDirectoryDefault":self.models == self.default_models,
            "startup":{"available":startup_available,"enabled":startup_enabled}});
        let sampling = actor
            .and_then(|actor| actor.sampling)
            .map_or_else(String::new, |actual| {
                let scale = match actual.scale {
                    Sampling::Economy => "1×",
                    Sampling::Balanced => "1.5×",
                    Sampling::Clear => "2×",
                };
                let samples = if actual.samples == 1 {
                    "无 MSAA".to_owned()
                } else {
                    format!("{}× MSAA", actual.samples)
                };
                let reduced = if actual.samples < actual.scale.msaa() {
                    " · 已降低采样"
                } else {
                    ""
                };
                format!("{} · {scale} · {samples}{reduced}", actual.renderer)
            });
        let status = match (&self.save_error, self.status.as_str()) {
            (Some(error), "") => error.clone(),
            (Some(error), status) => format!("{status}\n{error}"),
            (None, status) => status.to_owned(),
        };
        gui.send(&json!({"type":"state","state":state,"status":status,"quickStatus":status,"sampling":sampling}))?;
        Ok(())
    }

    fn commands(&mut self) -> Result<bool> {
        let commands: Vec<_> = self
            .gui
            .as_ref()
            .map_or_else(Vec::new, |gui| gui.commands.try_iter().collect());
        let mut commands = commands.into_iter().peekable();
        while let Some(command) = commands.next() {
            // HWND announcements only update the activation/visibility handles.
            if command["type"] == "view" {
                self.command(&command)?;
                continue;
            }
            self.status.clear();
            match self.command(&command) {
                Ok(false) => return Ok(false),
                Ok(true) => {
                    // Apply every value in order, but only persist and echo the
                    // final state in an already-queued burst of slider updates.
                    if matches!(command["type"].as_str(), Some("option" | "bubble_settings"))
                        && commands.peek().is_some_and(|next| {
                            next["type"] == command["type"] && next["key"] == command["key"]
                        })
                    {
                        continue;
                    }
                }
                Err(error) => self.status = error.to_string(),
            }
            self.save_profile();
            self.publish()?;
        }
        Ok(true)
    }

    fn command(&mut self, cmd: &Value) -> Result<bool> {
        let key = cmd["type"].as_str().unwrap_or_default();
        if self.imports.is_some()
            && matches!(
                key,
                "import" | "change_models_folder" | "reset_models_folder" | "model_delete"
            )
        {
            return Err("请等待模型导入完成".into());
        }
        let id = cmd["id"].as_str().unwrap_or(&self.profile.selected);
        let row = self.profile.characters.iter().position(|row| row.id == id);
        match key {
            "exit" => return Ok(false),
            "option" => self.option(cmd)?,
            "reset_preferences" => {
                let hint = self.profile.options["menuHintDismissed"].clone();
                self.profile.options = storage::defaults();
                self.profile.options["menuHintDismissed"] = hint;
                for actor in &mut self.actors {
                    actor.prompt_response = PromptResponse::default();
                    actor.options(&self.profile.options);
                }
            }
            "refresh_models" => self.profile.scan(&self.models)?,
            "change_models_folder" => {
                if let Some(directory) =
                    platform::choose_folder(self.full_window.unwrap_or(self.host))?
                {
                    self.relocate(directory)?;
                }
            }
            "reset_models_folder" => self.relocate(self.default_models.clone())?,
            "set_autostart" => {
                autostart::set(
                    self.profile_path
                        .parent()
                        .expect("profile path has a directory"),
                    flag(cmd, "enabled"),
                    self.preview,
                )?;
            }
            "open_models_folder" => {
                Command::new("explorer.exe").arg(&self.models).spawn()?;
            }
            "import" => self.start_import()?,
            "roster_select" => {
                if let Some(row) = row {
                    self.profile
                        .selected
                        .clone_from(&self.profile.characters[row].id);
                }
            }
            "roster_toggle" | "close_character" => {
                if let Some(row) = row {
                    self.toggle(row, key == "roster_toggle" && flag(cmd, "active"))?;
                }
            }
            "model_rename" => {
                if let Some(row) = row
                    && let Some(name) = cmd["name"].as_str()
                {
                    let name = name.trim();
                    if name.is_empty()
                        || name.chars().count() > 120
                        || name.chars().any(char::is_control)
                    {
                        return Err("请输入 1–120 个字符的单行名称".into());
                    }
                    self.profile.characters[row].name = name.to_owned();
                }
            }
            "model_locate" => {
                if let Some(row) = row {
                    let mut arg = std::ffi::OsString::from("/select,");
                    arg.push(&self.profile.characters[row].path);
                    Command::new("explorer.exe").arg(arg).spawn()?;
                }
            }
            "model_delete" => {
                if let Some(row) = row {
                    let path = &self.profile.characters[row].path;
                    let bundled = storage::bundled_model(path);
                    if storage::owns(&self.models, path) {
                        platform::recycle(path)?;
                    }
                    self.toggle(row, false)?;
                    self.profile.characters.remove(row);
                    if let Some(asset) = bundled {
                        self.profile.mark_bundled_removed(asset);
                    }
                    self.profile.scan(&self.models)?;
                }
            }
            "uniform_size" => {
                if let Some(first) = self.actors.first() {
                    let size = first.motion.zoom;
                    for row in &mut self.profile.characters {
                        row.zoom = size;
                    }
                    for actor in &mut self.actors {
                        actor.motion.zoom = size;
                        actor.surface_crop = None;
                    }
                }
            }
            "preview_bubble" => self.bubbles.push(Notice::preview()),
            "copy_agent_command" => {
                let quote =
                    |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', "''"));
                let executable = quote(&front_executable()?);
                let data = quote(
                    self.profile_path
                        .parent()
                        .expect("profile path has a directory"),
                );
                let command = format!(
                    "$OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n@{{ source='自定义'; phase='message'; text='任务进行中' }} | ConvertTo-Json -Compress | & {executable} --data-dir {data} --notify --stdin"
                );
                platform::copy_text(self.host, &command)?;
                if let Some(gui) = &mut self.gui {
                    gui.send(&json!({"type":"agent_result","detail":"通用命令已复制"}))?;
                }
            }
            "connect_agent" => {
                let data = self
                    .profile_path
                    .parent()
                    .expect("profile path has a directory");
                let detail = match presets::install(
                    cmd["agent"].as_str().unwrap_or_default(),
                    &front_executable()?,
                    data,
                ) {
                    Ok(result) => result,
                    Err(error) => error.to_string(),
                };
                if let Some(gui) = &mut self.gui {
                    gui.send(&json!({"type":"agent_result","detail":detail}))?;
                }
            }
            "prompt_submit" => {
                self.profile.options["promptSubmit"] =
                    json!(notifications::PromptSubmit::from_value(&cmd["value"]));
                if let Some(actor) = self.actors.first_mut() {
                    actor.prompt_response = PromptResponse::default();
                }
            }
            "bubble_settings" => {
                for (key, max) in [
                    ("bubbleOpacity", 100),
                    ("bubbleBlur", 24),
                    ("bubbleIdleSeconds", notifications::MAX_IDLE_SECONDS),
                ] {
                    if let Some(value) = cmd[key].as_u64().filter(|value| *value <= max) {
                        self.profile.options[key] = json!(value);
                    }
                }
            }
            "view" => {
                if let Some(id) = cmd["hwnd"].as_u64() {
                    let window = Some(HWND(id as usize as *mut _));
                    match cmd["surface"].as_str() {
                        Some("quick") => self.quick_window = window,
                        Some("full") => self.full_window = window,
                        _ => {}
                    }
                }
            }
            "ui_error" => {
                return Err(cmd["detail"]
                    .as_str()
                    .unwrap_or("WinUI 错误")
                    .to_owned()
                    .into());
            }
            _ => {
                self.status = "该操作尚未接入 Rust 预览版".to_owned();
            }
        }
        Ok(true)
    }

    fn option(&mut self, cmd: &Value) -> Result<()> {
        let key = cmd["key"].as_str().unwrap_or_default();
        if key == "mode" {
            let mode = serde_json::from_value::<Mode>(cmd["value"].clone())?;
            if let Some(actor) = self
                .actors
                .iter_mut()
                .find(|actor| actor.id == self.profile.selected)
            {
                actor.prompt_response = PromptResponse::default();
                actor.playback.set_mode(mode);
            }
        } else if let Some(previous) = self.profile.options.get(key) {
            let value = &cmd["value"];
            if (previous.is_boolean() && value.is_boolean())
                || (previous.is_number() && value.is_number())
                || (key == "cafeLookMode" && matches!(value.as_str(), Some("smooth" | "threshold")))
            {
                self.profile.options[key] = value.clone();
            }
            for actor in &mut self.actors {
                actor.options(&self.profile.options);
            }
        }
        Ok(())
    }

    fn mouse(&mut self, index: usize, event: platform::Event) -> Result<()> {
        let actor = &mut self.actors[index];
        let cursor = platform::cursor();
        match event.code {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN if actor.press.is_none() => {
                let mut press = Press {
                    from: cursor,
                    last: cursor,
                    anchor: actor.motion.position,
                    moved: false,
                    button: event.code,
                    physical: false,
                };
                press.physical = press.held();
                actor.press = Some(press);
                unsafe {
                    SetCapture(event.window);
                }
            }
            WM_MOUSEMOVE => actor.move_press(cursor, &self.limits),
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
                if actor
                    .press
                    .is_some_and(|press| press.button + 1 == event.code)
                {
                    self.finish_press(index, event.code, cursor)?;
                }
            }
            WM_CANCELMODE => self.finish_press(index, event.code, cursor)?,
            WM_CAPTURECHANGED if unsafe { GetCapture() } != event.window => {
                self.finish_press(index, event.code, cursor)?;
            }
            WM_MOUSEWHEEL => {
                let zoom = actor.motion.zoom;
                actor
                    .motion
                    .wheel(((event.data >> 16) as i16) as f32 / 120.0);
                if actor.motion.zoom != zoom {
                    actor.surface_crop = None;
                }
                if self.save_profile() {
                    self.publish()?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn finish_press(&mut self, index: usize, event: u32, cursor: Vec2) -> Result<()> {
        let actor = &mut self.actors[index];
        let Some(press) = actor.press.take() else {
            return Ok(());
        };
        if unsafe { GetCapture() } == actor.surface.window {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        if press.button == WM_LBUTTONDOWN {
            if press.moved {
                let scale = platform::monitor_scale(actor.motion.position);
                actor.motion.screen_scale(scale);
                actor.motion.drag_end(
                    actor.radius(&self.areas) * 2.0,
                    &self.areas,
                    &mut actor.playback,
                );
                actor.motion.release_drag();
                actor.surface_crop = None;
            } else if event == WM_LBUTTONUP
                && let Some(action) = actor.clicks.release(cursor)
            {
                if matches!(action, Event::Click) && actor.playback.mode() == Mode::Battle {
                    actor.motion.battle_click(cursor, &mut actor.playback);
                } else {
                    if matches!(action, Event::CycleMode) {
                        actor.prompt_response = PromptResponse::default();
                    }
                    actor.playback.event(action);
                }
            }
        }
        if press.moved && press.button != WM_LBUTTONDOWN {
            actor.motion.manual_rotation(false, &mut actor.playback);
        }
        if !press.moved && event == WM_RBUTTONUP {
            self.profile.selected.clone_from(&actor.id);
            self.show("quick")?;
        }
        self.save_profile();
        self.publish()
    }
}

fn nearest_work_area(areas: &[WorkArea], point: Vec2) -> Option<WorkArea> {
    areas.iter().copied().min_by(|a, b| {
        point
            .distance_squared(point.clamp(a.min, a.max))
            .total_cmp(&point.distance_squared(point.clamp(b.min, b.max)))
    })
}

fn visible_areas(areas: &[WorkArea]) -> Vec<WorkArea> {
    let mut limits: Vec<_> = areas
        .iter()
        .map(|area| {
            let center = (area.min + area.max) * 0.5;
            let floor = area.floor(platform::monitor_scale(center)).floor();
            WorkArea {
                min: area.min.ceil(),
                max: Vec2::new(area.max.x.floor(), floor),
            }
        })
        .filter(|area| area.max.cmpgt(area.min).all())
        .collect();
    limits.sort_by(|a, b| a.min.x.total_cmp(&b.min.x));
    limits
}

fn key_down(key: i32) -> bool {
    unsafe { GetAsyncKeyState(key) < 0 }
}

fn front_executable() -> std::io::Result<PathBuf> {
    env::var_os("BA_DESKTOP_PETS_LAUNCHER_PATH")
        .map(PathBuf::from)
        .map_or_else(env::current_exe, Ok)
}

fn visuals(options: &Value) -> (Sampling, Outline) {
    let sampling = match options["renderQuality"].as_u64() {
        Some(0) => Sampling::Economy,
        Some(1) => Sampling::Balanced,
        _ => Sampling::Clear,
    };
    let width = number(options, "outlineWidth", 60.0) / 100.0;
    let outline = match options["outlineMode"].as_u64() {
        Some(1) => Outline::Silhouette(width),
        Some(2) => Outline::Mesh(width),
        _ => Outline::Off,
    };
    (sampling, outline)
}

fn flag(value: &Value, key: &str) -> bool {
    value[key].as_bool().unwrap_or(false)
}

fn number(value: &Value, key: &str, default: f32) -> f32 {
    value[key].as_f64().map_or(default, |number| number as f32)
}

fn validate_model(data: &[u8]) -> Result<Model> {
    std::panic::catch_unwind(|| Model::load(data))
        .map_err(|_| "GLB 结构有误")?
        .map_err(Into::into)
}

fn read_model(path: &Path) -> Result<Model> {
    validate_model(&fs::read(path)?)
}

pub fn report(error: &str) {
    let message = platform::wide(error);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            w!("BA Desktop Pets"),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub fn run() -> Result<()> {
    let exe = env::current_exe()?;
    let root = exe
        .parent()
        .ok_or("Cannot locate the application directory")?;
    let preview = exe
        .file_stem()
        .is_some_and(|name| !name.eq_ignore_ascii_case("BA Desktop Pets"));
    let default_model = root
        .join("model")
        .join(ba_desktop_pets_core::default_model().file);
    let args = Args::read(root, preview)?;
    let data = std::path::absolute(&args.data)?;
    if let Some(hook) = args.hook {
        notifications::hook(&data, hook)?;
        return Ok(());
    }
    if args.notify {
        if !args.stdin {
            return Err("--notify requires --stdin".into());
        }
        notifications::from_stdin(&data)?;
        return Ok(());
    }
    if args.stdin {
        return Err("--stdin requires --notify".into());
    }
    if let Some(path) = &args.snapshot {
        let model_path = args.models.clone().unwrap_or_else(|| default_model.clone());
        return snapshot::write(
            &read_model(&model_path)?,
            path,
            args.mode,
            args.clip.as_deref(),
            args.sample,
            args.zoom.unwrap_or(1.0),
            args.serial_cpu,
        );
    }
    let program = env::var_os("BA_DESKTOP_PETS_PROGRAM_DIR")
        .map(PathBuf::from)
        .map_or_else(|| root.to_path_buf(), |path| path);
    let program = std::path::absolute(program)?;
    let default_models = if preview {
        data.join("rust-models")
    } else {
        program.join("model")
    };
    let _profile_lock = if args.review {
        None
    } else {
        fs::create_dir_all(&data)?;
        Some(
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(data.join("rust-profile.lock"))?,
        )
    };
    let diagnostics = args
        .diagnostics
        .then(|| diagnostics::Diagnostics::start(&data.join("logs")))
        .transpose()?;
    let profile_path = data.join(if preview {
        "rust-characters.json"
    } else {
        "characters.json"
    });
    let (mut profile, fresh) = if args.review {
        let (mut profile, _) = Profile::load(&profile_path)?;
        profile.characters.clear();
        profile.selected.clear();
        let source = args.models.clone().unwrap_or_else(|| default_model.clone());
        let index = profile.add(source, true);
        profile.characters[index].mode = args.mode.unwrap_or(Mode::Cafe);
        (profile, false)
    } else if preview || args.migrate_from.is_some() {
        fs::create_dir_all(&default_models)?;
        Profile::load(&profile_path)?
    } else {
        Profile::load_release(&profile_path, &program, !args.explicit_data)?
    };
    if let Some(source) = &args.migrate_from
        && !args.review
    {
        if !fresh {
            return Err("请选择尚无 Rust 预览资料的目标目录".into());
        }
        let source = std::path::absolute(source)?;
        profile = storage::migrate_legacy(&source, &default_models)?;
        storage::copy_behaviors(&source, &data)?;
        if !preview {
            profile.mark_migrated();
        }
    }
    let models = profile
        .models_directory
        .clone()
        .unwrap_or_else(|| default_models.clone());
    platform::register().map_err(|error| format!("注册桌宠窗口失败 ({error})"))?;
    let host = platform::Surface::new(&notifications::receiver_title(&data))
        .map_err(|error| format!("创建桌宠窗口失败 ({error})"))?;
    let mut tray = (!args.review)
        .then(|| platform::Tray::new(host.window).ok())
        .flatten();
    let _session = session::Session::new(host.window);
    let areas = platform::work_areas();
    let mut desktop = Desktop {
        host: host.window,
        gui: None,
        gui_path: root.join("winui/BaDesktopPets.Settings.exe"),
        profile,
        profile_path,
        saved_profile: None,
        save_error: None,
        imports: None,
        bubbles: Bubbles::default(),
        hint: None,
        models,
        default_models,
        preview,
        actors: Vec::new(),
        limits: visible_areas(&areas),
        areas,
        windows: Vec::new(),
        last_window_refresh: Instant::now(),
        status: String::new(),
        active_since_input: 0.0,
        last_frame: Instant::now(),
        motion_time: 0.0,
        reload_down: false,
        mouse_down: false,
        click_choice: 0,
        saved_at: Instant::now(),
        menu_open: false,
        quick_window: None,
        full_window: None,
        depth_order: Vec::new(),
        listening: false,
        raw_input: false,
        diagnostics,
        serial_cpu: args.serial_cpu,
        smooth: args.smooth,
        review: args.review,
    };
    if !args.review
        && let Err(error) = desktop.profile.scan(&desktop.models)
    {
        desktop.status = error.to_string();
    }
    desktop.profile.next_activation();
    let mut active: Vec<_> = desktop
        .profile
        .characters
        .iter()
        .enumerate()
        .filter_map(|(index, row)| row.active.then_some((row.activation_order, index)))
        .collect();
    active.sort_unstable();
    for (_, index) in active {
        if desktop.actors.len() == MAXIMUM {
            desktop.profile.characters[index].active = false;
        } else if let Err(error) = desktop.add_actor(index, None) {
            if args.review {
                return Err(error);
            }
            desktop.profile.characters[index].active = false;
            desktop.status = error.to_string();
        }
    }
    if let Some(path) = args.models
        && !args.review
    {
        desktop.import(&path)?;
    } else if fresh && args.migrate_from.is_none() && default_model.is_file() {
        desktop.import(&default_model)?;
        if !preview && let Some(actor) = desktop.actors.first_mut() {
            actor.playback.set_mode(Mode::Battle);
        }
    }
    if let Some(zoom) = args.zoom
        && let Some(actor) = desktop
            .actors
            .iter_mut()
            .find(|actor| actor.id == desktop.profile.selected)
    {
        actor.motion.zoom = zoom;
    }
    if let Some(actor) = desktop
        .actors
        .iter_mut()
        .find(|actor| actor.id == desktop.profile.selected)
    {
        if let Some(mode) = args.mode
            && !actor.playback.set_mode(mode)
            && args.clip.is_none()
            && args.sample.is_none()
        {
            return Err("该模型没有此模式所需的动作".into());
        }
        if args.clip.is_some() || args.sample.is_some() {
            actor
                .playback
                .set_preview(args.clip.as_deref(), args.sample)?;
        }
    }
    desktop.save_profile();
    let timer = platform::FrameTimer::start(host.window)?;
    if args.show || (!args.review && tray.as_ref().is_none_or(|tray| !tray.available())) {
        desktop.show("full")?;
    } else if !args.review
        && let Err(error) = desktop.prepare_menus()
    {
        // The menu can retry opening if startup preparation fails.
        desktop.status = error.to_string();
    }
    let exit_at = args.exit_after.map(|after| Instant::now() + after);
    'messages: loop {
        if let Some(diagnostics) = &desktop.diagnostics {
            diagnostics.phase("Windows message queue");
        }
        timer.set_idle(
            session::paused() || (desktop.actors.is_empty() && desktop.imports.is_none()),
        )?;
        let Some(events) = platform::events(&timer)? else {
            break;
        };
        if exit_at.is_some_and(|deadline| Instant::now() >= deadline) {
            break;
        }
        for event in events {
            if let Some(diagnostics) = &desktop.diagnostics {
                diagnostics.phase("Windows event dispatch");
            }
            match event.code {
                WM_CLOSE => break 'messages,
                WM_TIMER => {
                    if let Some(tray) = &mut tray {
                        tray.retry();
                    }
                    desktop.tick()?;
                }
                WM_DISPLAYCHANGE => {
                    desktop.update_displays();
                    timer.resync()?;
                }
                WM_SETTINGCHANGE | WM_DPICHANGED => desktop.update_displays(),
                platform::UI_COMMAND if !desktop.commands()? => break 'messages,
                platform::TRAY_EVENT => match tray.as_ref().and_then(|tray| tray.command(&event)) {
                    Some(platform::TrayCommand::Menu) => desktop.show("tray")?,
                    Some(platform::TrayCommand::Settings) => desktop.show("full")?,
                    None => {}
                },
                platform::EXPLORER_RESTART if event.window == host.window && !args.review => {
                    if let Some(tray) = &mut tray {
                        tray.register();
                    }
                }
                _ => {
                    if let Some(index) = desktop
                        .actors
                        .iter()
                        .position(|actor| actor.surface.window == event.window)
                        && let Err(error) = desktop.mouse(index, event)
                    {
                        desktop.status = error.to_string();
                    }
                }
            }
        }
    }
    desktop.persist()?;
    Ok(())
}
