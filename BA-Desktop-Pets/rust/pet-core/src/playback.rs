use crate::Model;
use crate::model::{BrakeProfile, blend_seconds};
use std::collections::{BTreeMap, VecDeque};

mod catalogue;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Cafe,
    Battle,
    Formation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stance {
    Normal,
    Stand,
    Kneel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Idle,
    React,
    Walk,
    Jump,
    Lift,
    Skill,
    Attack,
    Reload,
    Command,
    Victory,
    Retreat,
}

#[derive(Clone, Copy, Debug)]
pub enum Event {
    Click,
    HeadPat,
    Skill,
    AutoSkill,
    CycleMode,
    Lift,
    Drop,
    Walk(bool),
    Jump,
    Attack(bool),
    Reload,
    Command,
    Victory,
    Retreat,
    Stance(Stance),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub clip: usize,
    pub seconds: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transition {
    pub from: Sample,
    pub progress: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresentationPose {
    pub sample: Option<Sample>,
    pub generation: u64,
    pub blend: bool,
    pub held: bool,
}

#[derive(Clone, Copy, Debug)]
struct Segment {
    clip: usize,
    loops: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum AttackPhase {
    #[default]
    Start,
    Fire,
    Ready,
    End,
}

struct Interrupted {
    action: Action,
    segment: Option<Segment>,
    pending: VecDeque<Segment>,
    elapsed: f32,
}

pub struct Playback {
    catalogue: Vec<(String, f32)>,
    roles: BTreeMap<String, usize>,
    formation: Vec<(usize, Option<usize>)>,
    formation_index: usize,
    mode: Mode,
    stance: Stance,
    stopping_stance: Stance,
    action: Action,
    current: Option<Segment>,
    pending: VecDeque<Segment>,
    elapsed: f32,
    cafe_turning: bool,
    transition: Option<Transition>,
    generation: u64,
    inspecting: bool,
    cafe_click_pending: bool,
    attack_held: bool,
    attack_queued: bool,
    attack_phase: AttackPhase,
    keyboard_idle: f32,
    since_attack: f32,
    last_attack_request: f32,
    suspended: Option<Interrupted>,
    reload_buffered: bool,
    victory_buffered: bool,
    random: u64,
    brakes: Vec<(usize, BrakeProfile)>,
    fixed: bool,
    cafe: Option<CafeClips>,
}

struct CafeClips {
    idle: Option<usize>,
    walk: Option<usize>,
    pickup: Option<usize>,
    reactions: Vec<usize>,
}

impl Playback {
    pub fn new(model: &Model, mode: Mode, seed: u64) -> Self {
        let catalogue = model
            .clips()
            .map(|(name, seconds)| (name.to_owned(), seconds))
            .collect();
        let catalogue::Catalogue { roles, formation } = catalogue::discover(model);
        let brakes = ["Move_End_Normal", "Move_End_Stand", "Move_End_Kneel"]
            .into_iter()
            .filter_map(|role| roles.get(role).copied())
            .filter_map(|index| model.brake_profile(index).map(|profile| (index, profile)))
            .collect();
        let mut playback = Self {
            catalogue,
            roles,
            formation,
            formation_index: 0,
            mode: Mode::Cafe,
            stance: Stance::Normal,
            stopping_stance: Stance::Normal,
            action: Action::Idle,
            current: None,
            pending: VecDeque::new(),
            elapsed: 0.0,
            cafe_turning: false,
            transition: None,
            generation: 0,
            inspecting: false,
            cafe_click_pending: false,
            attack_held: false,
            attack_queued: false,
            attack_phase: AttackPhase::Start,
            keyboard_idle: 10.0,
            since_attack: 0.0,
            last_attack_request: 1.0,
            suspended: None,
            reload_buffered: false,
            victory_buffered: false,
            random: seed.max(1),
            brakes,
            fixed: false,
            cafe: None,
        };
        if !playback.set_mode(mode) {
            playback.idle();
        }
        playback
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn action(&self) -> Action {
        self.action
    }

    pub fn inspecting(&self) -> bool {
        self.inspecting
    }

    pub fn retreat_progress(&self, time_ahead: f32) -> Option<f32> {
        let sample = self.sample_for_presentation(time_ahead)?;
        (self.action == Action::Retreat && self.find(&["Vital_Retreat"]) == Some(sample.clip))
            .then(|| sample.seconds / self.catalogue[sample.clip].1.max(0.1))
    }

    pub fn supports(&self, mode: Mode) -> bool {
        match mode {
            Mode::Cafe => true,
            Mode::Battle => ["Normal", "Stand", "Kneel"]
                .into_iter()
                .any(|pose| self.supports_pose(pose)),
            Mode::Formation => !self.formation.is_empty(),
        }
    }

    pub fn set_mode(&mut self, mode: Mode) -> bool {
        if !self.supports(mode) {
            return false;
        }
        if self.mode != mode && mode == Mode::Formation {
            self.formation_index = self.random_index(self.formation.len());
        }
        self.mode = mode;
        self.stance = Stance::Normal;
        self.fixed = false;
        self.attack_held = false;
        self.cafe_click_pending = false;
        self.attack_queued = false;
        self.reload_buffered = false;
        self.victory_buffered = false;
        self.suspended = None;
        self.idle();
        true
    }

    pub fn set_inspection(&mut self, enabled: bool) {
        if self.inspecting != enabled {
            self.suspended = None;
            self.attack_queued = false;
            self.reload_buffered = false;
            self.victory_buffered = false;
            self.cafe_click_pending = false;
            self.stance = Stance::Normal;
            self.idle();
        }
        self.inspecting = enabled;
    }

    pub fn sample(&self) -> Option<Sample> {
        self.current.map(|segment| Sample {
            clip: segment.clip,
            seconds: self.elapsed,
        })
    }

    pub fn sample_for_presentation(&self, time_ahead: f32) -> Option<Sample> {
        let mut sample = self.sample()?;
        if self.fixed {
            return Some(sample);
        }
        let duration = self.catalogue[sample.clip].1;
        let time = sample.seconds + time_ahead.clamp(0.0, 0.032) * self.playback_rate();
        sample.seconds = if duration > 0.0 && self.current.is_some_and(|clip| clip.loops) {
            time % duration
        } else {
            time.min(duration)
        };
        Some(sample)
    }

    pub fn transition(&self) -> Option<Transition> {
        self.transition
    }

    pub fn presentation_pose(&self, time_ahead: f32) -> PresentationPose {
        PresentationPose {
            sample: self.sample_for_presentation(time_ahead),
            generation: self.generation,
            blend: !self.fixed,
            held: self.action == Action::Lift,
        }
    }

    pub fn steady_cycle(&self) -> bool {
        !self.fixed
            && self.transition.is_none()
            && matches!(self.action, Action::Idle | Action::Walk)
            && self.current.is_some_and(|segment| segment.loops)
    }

    fn playback_rate(&self) -> f32 {
        if self.mode == Mode::Cafe
            && self.action == Action::Idle
            && !self.cafe_turning
            && self.current.is_some_and(|segment| segment.loops)
        {
            0.75
        } else {
            1.0
        }
    }

    pub fn can_walk(&self) -> bool {
        !self.fixed && self.walk_clip().is_some()
    }

    pub(crate) fn battle_stopping(&self) -> bool {
        self.mode == Mode::Battle
            && self.action == Action::Walk
            && self.current.is_some_and(|segment| !segment.loops)
    }

    pub(crate) fn cafe_turn(&mut self, turning: bool) {
        if self.mode != Mode::Cafe
            || self.fixed
            || self.inspecting
            || !matches!(self.action, Action::Idle | Action::Walk)
        {
            return;
        }
        if turning {
            if self.action == Action::Walk {
                // A turn in place uses the same gait without restarting its pose.
                self.action = Action::Idle;
                self.cafe_turning = true;
            } else if !self.cafe_turning
                && let Some(clip) = self.walk_clip()
            {
                self.start(Action::Idle, Some(clip), true);
                self.cafe_turning = true;
            }
        } else if self.cafe_turning || self.action == Action::Walk {
            self.idle();
        }
    }

    pub fn set_preview(&mut self, name: Option<&str>, time: Option<f32>) -> Result<(), String> {
        let clip = if let Some(name) = name {
            self.catalogue
                .iter()
                .position(|(actual, _)| actual.eq_ignore_ascii_case(name))
                .ok_or_else(|| format!("模型中没有动作 {name}"))?
        } else {
            self.current
                .map(|current| current.clip)
                .ok_or_else(|| "模型中没有可播放的动作".to_owned())?
        };
        self.start(Action::Idle, Some(clip), false);
        self.transition = None;
        self.elapsed = time.unwrap_or(0.0).clamp(0.0, self.catalogue[clip].1);
        self.fixed = true;
        Ok(())
    }

    pub(crate) fn jump_duration(&self) -> Option<f32> {
        self.find(&["Move_Jump"]).map(|clip| self.catalogue[clip].1)
    }

    pub(crate) fn start_jump(&mut self, offset: f32) -> bool {
        self.event(Event::Jump);
        if self.action != Action::Jump {
            return false;
        }
        self.elapsed = offset;
        true
    }

    pub(crate) fn braking(&self) -> Option<BrakeProfile> {
        if self.mode != Mode::Battle
            || self.action != Action::Walk
            || !self.current.is_some_and(|segment| segment.loops)
        {
            return None;
        }
        let clip = self.find(&[Self::move_end(self.stopping_stance)])?;
        self.brakes
            .iter()
            .find_map(|&(entry, profile)| (entry == clip).then_some(profile))
    }

    pub fn keyboard_idle(&mut self, seconds: f32) {
        self.keyboard_idle = seconds.clamp(0.1, 120.0);
    }

    pub fn clip_name(&self) -> Option<&str> {
        self.current
            .map(|segment| self.catalogue[segment.clip].0.as_str())
    }

    pub fn has_clip(&self, name: &str) -> bool {
        self.named_clip(name).is_some()
    }

    fn named_clip(&self, name: &str) -> Option<usize> {
        self.catalogue.iter().position(|(actual, _)| actual == name)
    }

    pub fn cafe_clip(&self, role: &str) -> Option<&str> {
        let clip = if role == "Cafe_Idle" {
            self.find(&[role])
                .or_else(|| self.stance_clip("Idle"))
                .or_else(|| (!self.catalogue.is_empty()).then_some(0))
        } else if role == "Cafe_Walk" {
            self.find(&["Cafe_Walk", "Move_Ing"])
        } else if role == "Cafe_Pickup" {
            self.find(&["Cafe_Pickup"])
                .or_else(|| self.cafe_idle_clip())
        } else {
            self.find(&[role])
        };
        clip.map(|index| self.catalogue[index].0.as_str())
    }

    pub fn set_cafe_clips(
        &mut self,
        idle: &str,
        walk: Option<&str>,
        pickup: Option<&str>,
        reactions: &[String],
    ) {
        self.cafe = Some(CafeClips {
            idle: self.named_clip(idle),
            walk: walk.and_then(|name| self.named_clip(name)),
            pickup: pickup.and_then(|name| self.named_clip(name)),
            reactions: reactions
                .iter()
                .filter_map(|name| self.named_clip(name))
                .collect(),
        });
        if self.mode == Mode::Cafe && self.action == Action::Idle {
            self.idle();
        }
    }

    pub fn event(&mut self, event: Event) {
        match event {
            Event::CycleMode if !self.inspecting => {
                let candidates = match self.mode {
                    Mode::Cafe => [Mode::Battle, Mode::Formation],
                    Mode::Battle => [Mode::Formation, Mode::Cafe],
                    Mode::Formation => [Mode::Cafe, Mode::Battle],
                };
                if let Some(mode) = candidates.into_iter().find(|&mode| self.supports(mode)) {
                    self.set_mode(mode);
                }
            }
            Event::HeadPat | Event::Skill if self.action != Action::Lift => {
                let started = match event {
                    Event::HeadPat => self.react(),
                    _ => self.play_named(Action::Skill, &["Manual_Exs"], false),
                };
                if started {
                    self.suspended = None;
                    self.cafe_click_pending = false;
                    self.attack_queued = false;
                    self.reload_buffered = false;
                    self.victory_buffered = false;
                }
            }
            Event::AutoSkill
                if self.mode == Mode::Battle
                    && !matches!(
                        self.action,
                        Action::Lift
                            | Action::React
                            | Action::Skill
                            | Action::Jump
                            | Action::Reload
                            | Action::Victory
                            | Action::Retreat
                    ) =>
            {
                if let Some(clip) = self.find(&["Exs"]) {
                    self.suspended = Some(Interrupted {
                        action: self.action,
                        segment: self.current,
                        pending: std::mem::take(&mut self.pending),
                        elapsed: self.elapsed,
                    });
                    self.start(Action::Skill, Some(clip), false);
                }
            }
            Event::Lift => {
                self.suspended = None;
                self.cafe_click_pending = false;
                self.attack_queued = false;
                self.reload_buffered = false;
                self.victory_buffered = false;
                let clip = match (self.mode, &self.cafe) {
                    (Mode::Formation, _) => self.formation_pickup(),
                    (Mode::Cafe, Some(cafe)) => cafe.pickup,
                    (Mode::Battle, _) => self.find(&["Formation_Pickup"]),
                    _ => self.find(&["Cafe_Pickup"]),
                };
                let idle = if self.mode == Mode::Battle {
                    self.find(&["Normal_Idle"]).or_else(|| self.idle_clip())
                } else {
                    self.idle_clip()
                };
                self.start(Action::Lift, clip.or(idle), true);
            }
            Event::Drop if self.action == Action::Lift => {
                self.stance = Stance::Normal;
                if self.mode == Mode::Formation && !self.inspecting && self.formation.len() > 1 {
                    let step = 1 + self.random_index(self.formation.len() - 1);
                    self.formation_index = (self.formation_index + step) % self.formation.len();
                }
                self.idle();
            }
            Event::Click if self.mode == Mode::Cafe => match self.action {
                Action::Idle | Action::Walk => {
                    self.react();
                }
                Action::React => self.cafe_click_pending = true,
                _ => {}
            },
            Event::Click if self.action == Action::Idle && self.mode == Mode::Battle => {
                self.command();
            }
            Event::Walk(true) if self.cafe_turning => {
                self.cafe_turning = false;
                self.action = Action::Walk;
            }
            Event::Walk(true)
                if !self.inspecting && (self.action == Action::Idle || self.battle_stopping()) =>
            {
                if let Some(clip) = self.walk_clip() {
                    if self.mode == Mode::Battle {
                        let poses = [
                            ("Normal", Stance::Normal),
                            ("Stand", Stance::Stand),
                            ("Kneel", Stance::Kneel),
                        ];
                        let available: Vec<_> = poses
                            .into_iter()
                            .filter(|(prefix, _)| self.supports_pose(prefix))
                            .map(|(_, stance)| stance)
                            .collect();
                        if !available.is_empty() {
                            self.stopping_stance = available[self.random_index(available.len())];
                        }
                    }
                    self.start(Action::Walk, Some(clip), true);
                }
            }
            Event::Walk(false) if self.cafe_turning => self.idle(),
            Event::Walk(false)
                if self.action == Action::Walk
                    && self.current.is_some_and(|segment| segment.loops) =>
            {
                self.stop_walking();
            }
            Event::Jump
                if !self.inspecting
                    && self.mode == Mode::Battle
                    && matches!(self.action, Action::Walk | Action::Idle) =>
            {
                self.play_named(Action::Jump, &["Move_Jump"], false);
            }
            Event::Attack(held) if self.mode == Mode::Battle => {
                let pressed = held && !self.attack_held;
                self.attack_held = held;
                if pressed && self.action != Action::Reload {
                    self.since_attack = 0.0;
                    if self.last_attack_request >= 0.12 {
                        self.attack_queued = true;
                        self.last_attack_request = 0.0;
                    }
                    if self.action == Action::Idle && self.attack_queued {
                        self.begin_attack();
                    }
                }
            }
            Event::Reload if self.mode == Mode::Battle && self.stance_clip("Reload").is_some() => {
                if self.action == Action::Attack {
                    self.reload_buffered = true;
                } else if self.action == Action::Idle {
                    self.reload();
                }
            }
            Event::Command if self.mode == Mode::Battle => {
                if self.action == Action::Idle {
                    self.command();
                }
            }
            Event::Victory
                if self.mode == Mode::Battle
                    && !matches!(
                        self.action,
                        Action::Lift | Action::Retreat | Action::Victory
                    ) =>
            {
                if self.action == Action::Jump {
                    self.victory_buffered = true;
                } else {
                    self.victory();
                }
            }
            Event::Retreat if self.mode == Mode::Battle && self.action != Action::Lift => {
                self.suspended = None;
                if !self.sequence(
                    Action::Retreat,
                    &[self.find(&["Vital_Death"]), self.find(&["Vital_Retreat"])],
                ) {
                    self.set_mode(Mode::Cafe);
                }
            }
            Event::Stance(stance) if self.mode == Mode::Battle && self.action == Action::Idle => {
                if self.supports_pose(Self::stance_prefix(stance)) {
                    self.stance = stance;
                    self.idle();
                }
            }
            _ => {}
        }
    }

    pub fn tick(&mut self, dt: f32) {
        self.tick_with_landing(dt, false);
    }

    pub(crate) fn tick_with_landing(&mut self, dt: f32, keep_walking: bool) {
        if self.fixed || !dt.is_finite() || dt <= 0.0 || self.current.is_none() {
            return;
        }
        let dt = dt.min(0.1);
        self.since_attack += dt;
        self.last_attack_request += dt;
        let segment = self.current.unwrap();
        let duration = self.catalogue[segment.clip].1;
        if let Some(transition) = &mut self.transition {
            transition.progress += dt / blend_seconds(duration).max(f32::MIN_POSITIVE);
            if transition.progress >= 1.0 {
                self.transition = None;
            }
        }
        self.elapsed += dt * self.playback_rate();
        if segment.loops {
            self.elapsed = if duration > 0.0 {
                self.elapsed % duration
            } else {
                0.0
            };
        } else if self.elapsed >= duration {
            self.elapsed = duration;
            self.advance(keep_walking);
            return;
        }
        if self.mode == Mode::Battle && self.action == Action::Idle && self.attack_queued {
            self.begin_attack();
        } else if self.action == Action::Attack && self.attack_phase == AttackPhase::Ready {
            if self.reload_buffered || self.since_attack >= self.keyboard_idle {
                if !self.attack_stage(AttackPhase::End) {
                    self.finish_attack();
                }
            } else if self.attack_queued {
                self.fire();
            }
        }
    }

    fn advance(&mut self, keep_walking: bool) {
        if let Some(next) = self.pending.pop_front() {
            self.set_transition(Some(next.clip));
            self.current = Some(next);
            self.elapsed = 0.0;
            return;
        }
        match self.action {
            Action::Attack => {
                match self.attack_phase {
                    AttackPhase::Start => self.fire(),
                    AttackPhase::Fire => {
                        if self.attack_stage(AttackPhase::Ready) {
                            return;
                        }
                        if !self.attack_stage(AttackPhase::End) {
                            self.finish_attack();
                        }
                    }
                    _ => self.finish_attack(),
                }
                return;
            }
            Action::Skill => {
                if let Some(previous) = self.suspended.take() {
                    self.set_transition(previous.segment.map(|segment| segment.clip));
                    self.current = previous.segment;
                    self.pending = previous.pending;
                    self.action = previous.action;
                    self.elapsed = previous.elapsed;
                    return;
                }
                self.stance = Stance::Normal;
                self.attack_queued = false;
                self.reload_buffered = false;
            }
            Action::Retreat => {
                self.set_mode(Mode::Cafe);
                return;
            }
            Action::React => {
                if std::mem::take(&mut self.cafe_click_pending) && self.react() {
                    return;
                }
            }
            Action::Jump => {
                if std::mem::take(&mut self.victory_buffered) && self.victory() {
                    return;
                }
                if keep_walking && let Some(clip) = self.walk_clip() {
                    self.start(Action::Walk, Some(clip), true);
                } else {
                    self.stop_walking();
                }
                return;
            }
            Action::Victory => self.stance = Stance::Normal,
            _ => {}
        }
        self.idle();
    }

    fn idle(&mut self) {
        self.start(Action::Idle, self.idle_clip(), true);
    }

    fn stop_walking(&mut self) {
        self.stance = self.stopping_stance;
        if self.mode != Mode::Battle
            || !self.play_named(Action::Walk, &[Self::move_end(self.stance)], false)
        {
            self.idle();
        }
    }

    fn walk_clip(&self) -> Option<usize> {
        match self.mode {
            Mode::Cafe => self
                .cafe
                .as_ref()
                .and_then(|cafe| cafe.walk)
                .or_else(|| self.find(&["Cafe_Walk", "Move_Ing"])),
            Mode::Battle => self.find(&["Move_Ing"]),
            Mode::Formation => None,
        }
    }

    fn cafe_idle_clip(&self) -> Option<usize> {
        self.cafe
            .as_ref()
            .and_then(|cafe| cafe.idle)
            .or_else(|| self.find(&["Cafe_Idle"]))
            .or_else(|| self.stance_clip("Idle"))
            .or_else(|| (!self.catalogue.is_empty()).then_some(0))
    }

    pub(crate) fn placement_clips(&self) -> Vec<usize> {
        let mut clips: Vec<_> = self.formation.iter().map(|&(idle, _)| idle).collect();
        clips.extend(self.cafe_idle_clip());
        clips.extend(
            ["Normal", "Stand", "Kneel"]
                .into_iter()
                .filter_map(|stance| self.find(&[&format!("{stance}_Idle")])),
        );
        clips.sort_unstable();
        clips.dedup();
        clips
    }

    pub fn idle_clip(&self) -> Option<usize> {
        match self.mode {
            Mode::Cafe => self.cafe_idle_clip(),
            Mode::Battle => self.stance_clip("Idle"),
            Mode::Formation => self
                .formation
                .get(self.formation_index)
                .map(|&(idle, _)| idle),
        }
    }

    fn formation_pickup(&self) -> Option<usize> {
        if self.mode != Mode::Formation {
            return None;
        }
        self.formation
            .get(self.formation_index)
            .and_then(|&(_, pickup)| pickup)
    }

    fn find(&self, names: &[&str]) -> Option<usize> {
        names.iter().find_map(|name| self.roles.get(*name).copied())
    }

    fn supports_pose(&self, pose: &str) -> bool {
        self.roles.contains_key(&format!("{pose}_Idle"))
            && self.roles.contains_key(&format!("{pose}_Attack_Ing"))
    }

    fn stance_clip(&self, suffix: &str) -> Option<usize> {
        let preferred = Self::stance_prefix(self.stance);
        [preferred, "Normal", "Stand", "Kneel"]
            .into_iter()
            .find(|prefix| self.supports_pose(prefix))
            .and_then(|prefix| self.find(&[&format!("{prefix}_{suffix}")]))
    }

    fn stance_prefix(stance: Stance) -> &'static str {
        match stance {
            Stance::Normal => "Normal",
            Stance::Stand => "Stand",
            Stance::Kneel => "Kneel",
        }
    }

    fn move_end(stance: Stance) -> &'static str {
        match stance {
            Stance::Normal => "Move_End_Normal",
            Stance::Kneel => "Move_End_Kneel",
            Stance::Stand => "Move_End_Stand",
        }
    }

    fn begin_attack(&mut self) {
        self.attack_queued = false;
        if !self.attack_stage(AttackPhase::Start) {
            self.fire();
        }
    }

    fn react(&mut self) -> bool {
        let clip = if let Some(cafe) = &self.cafe {
            let count = cafe.reactions.len();
            if count == 0 {
                return false;
            }
            let choice = self.random_index(count);
            self.cafe.as_ref().map(|cafe| cafe.reactions[choice])
        } else {
            self.find(&["Cafe_Reaction"])
        };
        self.sequence(Action::React, &[clip])
    }

    fn fire(&mut self) {
        self.attack_queued = false;
        if !self.attack_stage(AttackPhase::Fire) {
            self.finish_attack();
        }
    }

    fn finish_attack(&mut self) {
        if std::mem::take(&mut self.reload_buffered) && self.reload() {
            return;
        }
        self.idle();
    }

    fn victory(&mut self) -> bool {
        self.suspended = None;
        self.reload_buffered = false;
        self.attack_queued = false;
        let end = self.find(&["Victory_End"]);
        self.sequence(
            Action::Victory,
            &[self.find(&["Victory_Start"]), end, end, end],
        )
    }

    fn attack_stage(&mut self, phase: AttackPhase) -> bool {
        let suffix = match phase {
            AttackPhase::Start => "Attack_Start",
            AttackPhase::Fire => "Attack_Ing",
            AttackPhase::Ready => "Attack_Delay",
            AttackPhase::End => "Attack_End",
        };
        let Some(clip) = self.stance_clip(suffix).or_else(|| {
            (phase == AttackPhase::Ready)
                .then(|| self.stance_clip("Idle"))
                .flatten()
        }) else {
            return false;
        };
        self.attack_phase = phase;
        self.start(Action::Attack, Some(clip), phase == AttackPhase::Ready);
        true
    }

    fn reload(&mut self) -> bool {
        self.attack_queued = false;
        self.sequence(
            Action::Reload,
            &[self
                .stance_clip("Reload")
                .or_else(|| self.stance_clip("Attack_Reload"))],
        )
    }

    fn command(&mut self) -> bool {
        let clip = self.stance_clip("Callsign").or_else(|| {
            let clip = self.find(&["Normal_Callsign"])?;
            self.stance = Stance::Normal;
            Some(clip)
        });
        self.sequence(Action::Command, &[clip])
    }

    fn start(&mut self, action: Action, clip: Option<usize>, loops: bool) {
        self.set_transition(clip);
        self.action = action;
        self.cafe_turning = false;
        self.current = clip.map(|clip| Segment { clip, loops });
        self.pending.clear();
        self.elapsed = 0.0;
    }

    fn set_transition(&mut self, clip: Option<usize>) {
        self.generation = self.generation.wrapping_add(1);
        self.transition = clip.and(self.sample()).map(|from| Transition {
            from,
            progress: 0.0,
        });
    }

    fn play_named(&mut self, action: Action, names: &[&str], loops: bool) -> bool {
        let Some(clip) = self.find(names) else {
            return false;
        };
        self.start(action, Some(clip), loops);
        true
    }

    fn sequence(&mut self, action: Action, clips: &[Option<usize>]) -> bool {
        let mut clips = clips.iter().copied().flatten();
        let Some(first) = clips.next() else {
            return false;
        };
        self.start(action, Some(first), false);
        self.pending
            .extend(clips.map(|clip| Segment { clip, loops: false }));
        true
    }

    fn random_index(&mut self, count: usize) -> usize {
        self.random ^= self.random >> 12;
        self.random ^= self.random << 25;
        self.random ^= self.random >> 27;
        (self.random.wrapping_mul(0x2545_f491_4f6c_dd1d) as usize) % count
    }
}
