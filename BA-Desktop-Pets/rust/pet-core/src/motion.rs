use crate::crowd::{Steering, WalkStep};
use crate::desktop_route::{clears_peer, next_waypoint};
use crate::model::{Bounds, BrakeProfile, Model};
use crate::{Action, DesktopView, Event, Mode, Playback};
use glam::{Vec2, Vec3};
use std::f32::consts::{PI, TAU};

#[derive(Clone, Copy, Debug)]
pub struct WorkArea {
    pub min: Vec2,
    pub max: Vec2,
}

impl WorkArea {
    pub fn contains(self, point: Vec2) -> bool {
        point.cmpge(self.min).all() && point.cmple(self.max).all()
    }

    pub fn floor(self, scale: f32) -> f32 {
        (self.max.y - 6.0 * scale).max(self.min.y)
    }

    fn project(self, point: Vec2, radius: f32, scale: f32) -> Vec2 {
        let inset = Vec2::splat(radius).min((self.max - self.min) * 0.5);
        let min = self.min + inset;
        let max = Vec2::new(self.max.x - inset.x, self.floor(scale).max(min.y));
        point.clamp(min, max)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Obstacle {
    pub id: u64,
    pub center: Vec2,
    pub radius: f32,
    pub velocity: Vec2,
    pub landing: Option<Vec2>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Off,
    Smooth,
    Threshold,
}

#[derive(Clone, Copy, Debug)]
pub struct Preferences {
    pub wandering: bool,
    pub battle_walking: bool,
    pub following: bool,
    pub look: Look,
    pub right_drag_rotation: bool,
    pub idle_seconds: f32,
    pub input_seconds: f32,
    pub near: f32,
    pub far: f32,
    pub walk_interval: f32,
    pub walk_distance: f32,
    pub walk_time_jitter: f32,
    pub walk_distance_jitter: f32,
    pub battle_skill_probability: f32,
    pub battle_click_probability: f32,
    pub battle_look: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            wandering: true,
            battle_walking: true,
            following: false,
            look: Look::Threshold,
            right_drag_rotation: true,
            idle_seconds: 30.0,
            input_seconds: 5.0,
            near: 1.0,
            far: 5.0,
            walk_interval: 10.0,
            walk_distance: 5.0,
            walk_time_jitter: 0.5,
            walk_distance_jitter: 0.5,
            battle_skill_probability: 0.01,
            battle_click_probability: 0.5,
            battle_look: true,
        }
    }
}

pub struct Environment<'a> {
    pub cursor: Vec2,
    pub eyes: Option<Vec2>,
    pub idle: f32,
    pub active: f32,
    pub areas: &'a [WorkArea],
    pub windows: &'a [WorkArea],
    pub peers: &'a [Obstacle],
}

impl Environment<'_> {
    fn follows_pointer(&self, pointer: Vec2) -> bool {
        pointer.is_finite()
            && (self.areas.is_empty()
                || self
                    .areas
                    .iter()
                    .any(|area| pointer.cmpge(area.min).all() && pointer.cmplt(area.max).all()))
    }

    fn tracks_pointer(&self, pointer: Vec2) -> bool {
        // The last physical pixel catches a pointer pushed against an exposed
        // edge. A shared monitor seam still has a usable pixel on either side.
        pointer.is_finite()
            && (self.areas.is_empty()
                || [Vec2::ZERO, Vec2::X, -Vec2::X, Vec2::Y, -Vec2::Y]
                    .into_iter()
                    .all(|offset| {
                        let point = pointer + offset;
                        self.areas
                            .iter()
                            .any(|area| point.cmpge(area.min).all() && point.cmplt(area.max).all())
                    }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Travel {
    Follow,
    Wander,
    Return,
}

struct Jump {
    start: Vec2,
    landing: Vec2,
    yaw: f32,
    elapsed: f32,
    duration: f32,
}

struct Stop {
    origin: Vec2,
    target: Vec2,
    elapsed: f32,
    profile: BrakeProfile,
    follow_cursor: Option<Vec2>,
}

struct GazeTarget {
    cursor: Vec2,
    anchor: Vec2,
    zoom: f32,
    has_eyes: bool,
    offset: Vec2,
}

pub struct Motion {
    pub position: Vec2,
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    pub settings: Preferences,
    home: Vec2,
    target: Option<(Travel, Vec2)>,
    jump: Option<Jump>,
    stop: Option<Stop>,
    speed: f32,
    velocity: Vec2,
    id: u64,
    ground: Option<DesktopView>,
    resting_bounds: Option<Bounds>,
    placement_boxes: Vec<(usize, Vec<Bounds>, Vec<Vec3>)>,
    steering: Steering,
    follow_cursor: Option<Vec2>,
    follow_input: Option<Vec2>,
    follow_age: f32,
    follow_heading: Option<f32>,
    follow_away: bool,
    screen_scale: f32,
    next_wander: f32,
    skill_timer: f32,
    was_idle: bool,
    dragging: bool,
    rotating: bool,
    rotation_placement: Option<(Vec2, f32, f32)>,
    interaction_cooldown: f32,
    gaze_turn: bool,
    return_turn: bool,
    gaze_placement_yaw: Option<f32>,
    gait_hold: f32,
    gaze_target: Option<GazeTarget>,
    menu: bool,
    inspection_yaw: Option<(f32, Option<f32>)>,
    skill_yaw: Option<f32>,
    random: u64,
    cafe_rules: [bool; 3],
}

impl Motion {
    pub fn new(position: Vec2, seed: u64) -> Self {
        Self {
            position,
            yaw: 0.0,
            pitch: 0.0,
            zoom: 1.0,
            settings: Preferences::default(),
            home: position,
            target: None,
            jump: None,
            stop: None,
            speed: 0.0,
            velocity: Vec2::ZERO,
            id: seed,
            ground: None,
            resting_bounds: None,
            placement_boxes: Vec::new(),
            steering: Steering::default(),
            follow_cursor: None,
            follow_input: None,
            follow_age: 0.0,
            follow_heading: None,
            follow_away: false,
            screen_scale: 1.0,
            next_wander: 0.0,
            skill_timer: 0.0,
            was_idle: false,
            dragging: false,
            rotating: false,
            rotation_placement: None,
            interaction_cooldown: 0.0,
            gaze_turn: false,
            return_turn: false,
            gaze_placement_yaw: None,
            gait_hold: 0.0,
            gaze_target: None,
            menu: false,
            inspection_yaw: None,
            skill_yaw: None,
            random: seed.max(1),
            cafe_rules: [true; 3],
        }
    }

    pub fn with_model_bounds(mut self, model: &Model) -> Self {
        self.resting_bounds = Some(model.desktop_bounds());
        self
    }

    pub fn measure_placement(&mut self, model: &Model, playback: &Playback) {
        self.placement_boxes = playback
            .placement_clips()
            .into_iter()
            .map(|clip| {
                (
                    clip,
                    model.idle_placement_boxes(clip),
                    model.idle_floor_points(clip),
                )
            })
            .collect();
    }

    pub fn menu(&mut self, open: bool) {
        self.menu = open;
    }

    pub fn cafe_behavior(&mut self, wander: bool, return_home: bool, look: bool) {
        self.cafe_rules = [wander, return_home, look];
        match self.target {
            Some((Travel::Wander, _)) if !wander => self.target = None,
            Some((Travel::Return, _)) if !return_home => self.target = None,
            _ => {}
        }
    }

    pub fn landing(&self) -> Option<Vec2> {
        self.jump.as_ref().map(|jump| jump.landing)
    }

    pub fn desktop_view(&mut self, view: Option<DesktopView>) {
        if self.ground.is_some() != view.is_some() {
            self.speed = 0.0;
            self.follow_heading = None;
            self.follow_cursor = None;
        }
        self.ground = view;
    }

    pub fn obstacle(&self, radius: f32) -> Obstacle {
        Obstacle {
            id: self.id,
            center: self.position,
            radius,
            velocity: self.velocity,
            landing: self.landing(),
        }
    }

    pub fn render_position(&self, time_ahead: f32) -> Vec2 {
        let destination = self
            .landing()
            .or_else(|| self.stop.as_ref().map(|stop| stop.target))
            .or_else(|| self.target.map(|(_, target)| target));
        let (Some(direction), Some(destination)) = (self.velocity.try_normalize(), destination)
        else {
            return self.position;
        };
        let remaining = direction.dot(destination - self.position).max(0.0);
        self.position
            + direction * (self.velocity.length() * time_ahead.clamp(0.0, 0.032)).min(remaining)
    }

    pub fn follow_settings(&mut self, enabled: bool, near: f32, far: f32) {
        if enabled != self.settings.following {
            self.follow_input = None;
        }
        if (
            self.settings.following,
            self.settings.near,
            self.settings.far,
        ) != (enabled, near, far)
        {
            self.follow_cursor = None;
        }
        self.settings.following = enabled;
        self.settings.near = near;
        self.settings.far = far;
    }

    fn reset_steering(&mut self) {
        self.velocity = Vec2::ZERO;
        self.gait_hold = 0.0;
        self.return_turn = false;
        self.steering = Steering::default();
        self.follow_cursor = None;
        self.follow_heading = None;
    }

    pub fn inspection(&mut self, on: bool, playback: &mut Playback) {
        if on && self.inspection_yaw.is_none() {
            self.inspection_yaw = Some((self.yaw, self.gaze_placement_yaw.take()));
            self.target = None;
            self.jump = None;
            self.stop = None;
            self.speed = 0.0;
            self.gaze_turn = false;
            self.gaze_target = None;
            self.reset_steering();
        } else if !on && let Some((yaw, placement_yaw)) = self.inspection_yaw.take() {
            self.yaw = yaw;
            self.gaze_placement_yaw = placement_yaw;
            self.pitch = 0.0;
        }
        playback.set_inspection(on);
    }

    pub fn drag_start(&mut self, playback: &mut Playback) {
        self.dragging = true;
        self.rotation_placement = None;
        self.target = None;
        self.jump = None;
        self.stop = None;
        self.speed = 0.0;
        self.skill_yaw = None;
        self.gaze_turn = false;
        self.gaze_target = None;
        self.yaw = 0.0;
        self.gaze_placement_yaw = None;
        self.pitch = 0.0;
        self.reset_steering();
        playback.event(Event::Lift);
    }

    pub fn screen_scale(&mut self, scale: f32) {
        self.screen_scale = scale;
    }

    pub fn manual_rotation(&mut self, rotating: bool, playback: &mut Playback) {
        if self.rotating == rotating {
            return;
        }
        self.rotating = rotating;
        self.target = None;
        self.stop = None;
        self.speed = 0.0;
        self.reset_steering();
        self.interaction_cooldown = 2.0;
        playback.event(Event::Walk(false));
    }

    pub fn release_drag(&mut self) {
        self.interaction_cooldown = 2.0;
    }

    pub fn drag_to(&mut self, position: Vec2) {
        if self.dragging && position.is_finite() {
            self.position = position;
        }
    }

    pub fn placement_outline(
        &self,
        position: Vec2,
        playback: &Playback,
        yaw: f32,
    ) -> Option<WorkArea> {
        let (view, resting) = self.ground.zip(self.resting_bounds)?;
        let idle = playback.idle_clip();
        let geometry = self
            .placement_boxes
            .iter()
            .find(|(clip, boxes, _)| Some(*clip) == idle && !boxes.is_empty());
        let boxes = geometry.map_or(std::slice::from_ref(&resting), |(_, boxes, _)| boxes);
        let mut outline = view.project_outline(position, resting, boxes, yaw);
        outline.min -= Vec2::splat(2.0);
        outline.max += Vec2::splat(2.0);
        if let Some((_, _, points)) = geometry {
            if let Some(bottom) = view.project_floor(position, resting, points, yaw) {
                outline.max.y = bottom;
            }
        }
        Some(outline)
    }

    pub fn drag_end(&mut self, body: f32, areas: &[WorkArea], playback: &mut Playback) {
        if !self.dragging {
            return;
        }
        self.dragging = false;
        self.position = project(self.position, body * 0.5, self.screen_scale, areas);
        self.home = self.position;
        playback.event(Event::Drop);
    }

    pub fn rotate(&mut self, delta: Vec2) -> bool {
        if !delta.is_finite()
            || (!self.settings.right_drag_rotation && self.inspection_yaw.is_none())
        {
            return false;
        }
        if self.manual_placement_yaw().is_none() {
            let yaw = self
                .gaze_placement_yaw
                .unwrap_or_else(|| self.display_yaw());
            self.rotation_placement = Some((self.position, self.zoom, yaw));
        }
        self.yaw = wrap(self.yaw + delta.x);
        self.gaze_placement_yaw = None;
        self.gaze_target = None;
        if self.inspection_yaw.is_some() {
            self.pitch = wrap(self.pitch + delta.y);
        }
        if self.skill_yaw.is_some() {
            self.skill_yaw = Some(self.yaw);
        }
        true
    }

    pub fn wheel(&mut self, notches: f32) {
        if notches.is_finite() {
            let zoom = (self.zoom * 1.08_f32.powf(notches)).clamp(0.45, 1.65);
            if self.zoom != zoom {
                self.rotation_placement = None;
            }
            self.zoom = zoom;
            self.follow_cursor = None;
        }
    }

    pub fn display_yaw(&self) -> f32 {
        self.skill_yaw.map_or(self.yaw, |yaw| wrap(yaw + PI * 0.5))
    }

    pub fn gaze_placement_yaw(&self) -> Option<f32> {
        self.gaze_placement_yaw
    }

    pub fn manual_placement_yaw(&self) -> Option<f32> {
        self.rotation_placement
            .filter(|&(position, zoom, _)| position == self.position && zoom == self.zoom)
            .map(|(_, _, yaw)| yaw)
    }

    pub fn battle_click(&mut self, cursor: Vec2, playback: &mut Playback) {
        if self.random() < self.settings.battle_click_probability {
            playback.event(Event::Command);
            if playback.action() == Action::Command
                && self.settings.battle_look
                && self.inspection_yaw.is_none()
            {
                let direction = cursor - self.position;
                if direction.is_finite() && direction.length_squared() > 1.0 {
                    self.yaw = angle_to(direction);
                    self.gaze_placement_yaw = None;
                }
            }
        }
    }

    pub fn tick(&mut self, dt: f32, body: f32, env: &Environment<'_>, playback: &mut Playback) {
        if !dt.is_finite() || dt <= 0.0 || !body.is_finite() || body <= 0.0 {
            return;
        }
        let dt = dt.min(0.1);
        if playback.mode() != Mode::Cafe {
            self.gaze_placement_yaw = None;
            self.return_turn = false;
        }
        self.interaction_cooldown = (self.interaction_cooldown - dt).max(0.0);
        self.gait_hold = (self.gait_hold - dt).max(0.0);
        let start = self.position;
        self.advance(dt, body, env, playback);
        if self.position != start {
            self.rotation_placement = None;
        }
        self.velocity = (self.position - start) / dt;
    }

    fn advance(&mut self, dt: f32, body: f32, env: &Environment<'_>, playback: &mut Playback) {
        if self.advance_jump_or_stop(dt, body, env, playback) || self.menu {
            return;
        }
        if playback.mode() == Mode::Battle
            && !self.dragging
            && env.active >= self.settings.input_seconds
        {
            self.skill_timer += dt;
            if self.skill_timer >= self.settings.input_seconds.max(0.25) {
                self.skill_timer = 0.0;
                if self.random() < self.settings.battle_skill_probability {
                    playback.event(Event::AutoSkill);
                }
            }
        } else {
            self.skill_timer = 0.0;
        }
        if playback.action() == Action::Skill {
            self.skill_yaw.get_or_insert(self.yaw);
        } else {
            self.skill_yaw = None;
        }
        self.plan(dt, body, env, playback);
        // A newly planned jump or stop uses this step for both travel and pose.
        if !self.advance_jump_or_stop(dt, body, env, playback) {
            playback.tick(dt);
        }
        if playback.action() != Action::Skill {
            self.skill_yaw = None;
        }
    }

    fn advance_jump_or_stop(
        &mut self,
        dt: f32,
        body: f32,
        env: &Environment<'_>,
        playback: &mut Playback,
    ) -> bool {
        if let Some(jump) = &mut self.jump {
            if playback.action() == Action::Jump {
                jump.elapsed = (jump.elapsed + dt).min(jump.duration);
                self.position = jump.start.lerp(jump.landing, jump.elapsed / jump.duration);
                let limit = 240.0_f32.to_radians() * dt;
                self.yaw = wrap(self.yaw + wrap(jump.yaw - self.yaw).clamp(-limit, limit));
                let landed = jump.duration - jump.elapsed <= 1.0e-5;
                if landed {
                    self.position = jump.landing;
                    self.jump = None;
                    // Decide from the current pointer and landing position
                    // before selecting the first grounded animation.
                    if !self.menu
                        && self.settings.following
                        && self
                            .target
                            .is_some_and(|(travel, _)| travel == Travel::Follow)
                    {
                        self.follow(dt, body, env.active >= self.settings.input_seconds, env);
                    }
                }
                let keep_walking = !self.menu
                    && self.target.is_some_and(|(travel, point)| {
                        self.position.distance_squared(point) > 1.0
                            && (travel != Travel::Follow
                                || self.settings.following && env.follows_pointer(env.cursor))
                    });
                if landed && !keep_walking && !self.menu {
                    self.target = None;
                    self.speed = 0.0;
                }
                playback.tick_with_landing(dt, keep_walking);
                return true;
            }
            self.jump = None;
        }
        // An airborne pet completes the crossing even if its menu opens.
        if self.menu {
            return false;
        }
        if playback.battle_stopping()
            && self.settings.following
            && let Some(cursor) = self
                .stop
                .as_mut()
                .and_then(|stop| stop.follow_cursor.as_mut())
            && cursor.distance_squared(env.cursor) >= 4.0
        {
            *cursor = env.cursor;
            self.follow(dt, body, env.active >= self.settings.input_seconds, env);
            if self.target.is_some() {
                self.stop = None;
                self.follow_heading = None;
                // The next route starts at the current position, without the
                // velocity from the abandoned stop or its window-crossing heading.
                self.velocity = Vec2::ZERO;
            }
        }
        if let Some(stop) = &mut self.stop {
            if playback.battle_stopping() {
                stop.elapsed = (stop.elapsed + dt).min(stop.profile.time);
                let distance = stop.profile.progress(stop.elapsed);
                let position = stop.origin.lerp(stop.target, distance);
                let free = env.peers.iter().all(|peer| {
                    clears_peer(
                        self.position,
                        position,
                        peer.center,
                        peer.radius + body * 0.5,
                    )
                });
                if free {
                    self.position = position;
                }
                if stop.elapsed >= stop.profile.time || !free {
                    self.stop = None;
                }
                playback.tick(dt);
                return true;
            }
            self.stop = None;
        }
        false
    }

    fn plan(&mut self, dt: f32, body: f32, env: &Environment<'_>, playback: &mut Playback) {
        if self.dragging
            || self.rotating
            || self.inspection_yaw.is_some()
            || self.interaction_cooldown > 0.0
        {
            return;
        }
        if playback.mode() == Mode::Formation {
            self.target = None;
            self.speed = 0.0;
            if !self.settings.right_drag_rotation && self.skill_yaw.is_none() {
                self.yaw = 0.0;
            }
            return;
        }
        if !matches!(playback.action(), Action::Idle | Action::Walk) {
            self.speed = 0.0;
            return;
        }
        let idle = env.idle >= self.settings.idle_seconds;
        let active = env.active >= self.settings.input_seconds;
        if !idle
            && self.was_idle
            && self.settings.wandering
            && self.cafe_rules[1]
            && !self.settings.following
            && playback.mode() == Mode::Cafe
        {
            self.target = Some((Travel::Return, self.home));
        }
        self.was_idle = idle;
        if !playback.can_walk() {
            self.target = None;
        } else if self.settings.following {
            self.follow(dt, body, active, env);
        } else {
            self.follow_cursor = None;
            if self
                .target
                .is_some_and(|(travel, _)| travel == Travel::Follow)
            {
                self.target = None;
            }
        }
        self.next_wander = (self.next_wander - dt).max(0.0);
        let wander = self.settings.wandering
            && idle
            && (playback.mode() != Mode::Cafe || self.cafe_rules[0]);
        let battle_walk = self.settings.battle_walking && playback.mode() == Mode::Battle && active;
        if playback.can_walk()
            && self.target.is_none()
            && !self.settings.following
            && self.next_wander == 0.0
            && (wander || battle_walk)
        {
            self.wander(body, env, battle_walk, playback);
        }
        if let Some((travel, point)) = self.target {
            self.return_turn = false;
            self.walk(dt, body, env, travel, point, playback);
        } else {
            self.speed = 0.0;
            self.steering = Steering::default();
            self.follow_heading = None;
            if self.return_turn {
                self.turn_home(dt, playback);
            } else if playback.mode() == Mode::Cafe
                && self.cafe_rules[2]
                && (active || (!self.settings.following && !self.settings.wandering))
            {
                self.look(dt, body, env, playback);
            } else {
                self.gaze_turn = false;
                self.gaze_target = None;
                self.finish_walk(playback);
            }
        }
    }

    fn follow(&mut self, dt: f32, body: f32, active: bool, env: &Environment<'_>) {
        let was_following = self
            .target
            .is_some_and(|(travel, _)| travel == Travel::Follow);
        if !env.follows_pointer(env.cursor) {
            if was_following {
                self.target = None;
            }
            self.follow_cursor = None;
            self.follow_input = Some(env.cursor);
            return;
        }
        let moved = self.follow_input.is_some_and(|previous| {
            previous.distance_squared(env.cursor) >= 4.0 || !env.follows_pointer(previous)
        });
        if moved || self.follow_input.is_none() {
            self.follow_input = Some(env.cursor);
        }
        if !active && !moved && !was_following {
            return;
        }
        let center = self
            .ground
            .map_or(self.position, |view| view.body_center(self.position));
        let offset = center - env.cursor;
        let distance = offset.length();
        let near = self.settings.near.max(0.0) * body;
        let far = (self.settings.far * body).max(near);
        let middle = (near + far) * 0.5;
        if was_following {
            let reached = if self.follow_away {
                near <= 0.0 || distance >= middle - 1.0
            } else {
                distance <= middle + 1.0
            };
            if reached {
                self.target = None;
                self.follow_cursor = None;
                return;
            }
        } else if ((near - 1.0).max(0.0)..=far + 1.0).contains(&distance) {
            return;
        }
        self.follow_age += dt;
        // Keep the current destination when the pointer stops. Recomputing its
        // radial offset from the moving pet can otherwise keep sliding it along an edge.
        if self.follow_cursor.is_some_and(|cursor| {
            cursor.distance_squared(env.cursor) < 4.0 || was_following && self.follow_age < 0.05
        }) {
            return;
        }
        let heading = offset.try_normalize().unwrap_or(Vec2::X);
        let desired = env.cursor + heading * middle;
        let foot = self
            .ground
            .map_or(desired, |view| view.foot_at_center(desired));
        let target = project(foot, body * 0.5, self.screen_scale, env.areas);
        self.follow_age = 0.0;
        self.follow_cursor = Some(env.cursor);
        let target_center = self.ground.map_or(target, |view| view.body_center(target));
        let approaches = (target_center - env.cursor).length_squared() < offset.length_squared();
        if target.distance(self.position) > 1.0 && (near > 0.0 || approaches) {
            if !was_following {
                self.follow_away = distance < near;
            }
            self.target = Some((Travel::Follow, target));
        } else {
            self.target = None;
        }
    }

    fn wander(&mut self, body: f32, env: &Environment<'_>, away: bool, playback: &Playback) {
        let angle = self.random() * TAU;
        let distance = self.settings.walk_distance
            * (1.0 + self.settings.walk_distance_jitter * (self.random() * 2.0 - 1.0))
            * if away { 0.5 } else { 1.0 };
        let offset = |heading: Vec2| {
            self.ground.map_or(heading * (body * distance), |view| {
                let pixel_per_unit = view.screen_vector(self.position, Vec2::X).length().max(1.0);
                view.screen_vector(self.position, heading * (body * distance / pixel_per_unit))
            })
        };
        let retreat = (away && env.tracks_pointer(env.cursor))
            .then(|| {
                let direction = self.position - env.cursor;
                self.ground
                    .map_or(direction, |view| {
                        view.ground_vector(self.position, direction)
                    })
                    .try_normalize()
            })
            .flatten();
        let mut headings = retreat
            .into_iter()
            .flat_map(|direction| {
                [0.0_f32, 15.0, -15.0, 30.0, -30.0, 45.0, -45.0]
                    .map(|turn| direction.rotate(Vec2::from_angle(turn.to_radians())))
            })
            .chain((0..8).map(|index| Vec2::from_angle(angle + index as f32 * TAU / 8.0)));
        let radius = body * 0.5;
        let max_gap = route_gap(body, playback);
        // Reject the heading when the complete trip cannot end on a screen.
        // Clamping the goal would turn rejected headings into edge-bound walks.
        self.target = headings.find_map(|heading| {
            let point = self.position + offset(heading);
            let outline = self.ground.zip(self.resting_bounds).map_or(
                WorkArea {
                    min: point - Vec2::X * radius,
                    max: point + Vec2::X * radius,
                },
                |(view, bounds)| view.project_outline(point, bounds, &[bounds], angle_to(heading)),
            );
            let fits = env.areas.is_empty()
                || env.areas.iter().any(|area| {
                    area.contains(outline.min)
                        && outline.max.x <= area.max.x
                        && outline.max.y <= area.floor(self.screen_scale)
                });
            (fits
                && point.distance_squared(self.position) > 1.0
                && next_waypoint(self.position, point, env.areas, radius, max_gap).is_some())
            .then_some((Travel::Wander, point))
        });
        self.next_wander = (self.settings.walk_interval
            * (1.0 + self.settings.walk_time_jitter * (self.random() * 2.0 - 1.0)))
            .max(0.1);
    }

    fn walk(
        &mut self,
        dt: f32,
        body: f32,
        env: &Environment<'_>,
        travel: Travel,
        point: Vec2,
        playback: &mut Playback,
    ) {
        let radius = body * 0.5;
        let fallback_speed = body
            * if playback.mode() == Mode::Battle {
                1.8
            } else {
                0.6
            };
        let max_gap = route_gap(body, playback);
        let Some(waypoint) = next_waypoint(self.position, point, env.areas, radius, max_gap) else {
            if travel == Travel::Wander {
                self.target = None;
            }
            self.speed = 0.0;
            self.finish_walk(playback);
            return;
        };
        let offset = waypoint - self.position;
        let distance = offset.length();
        let screen_speed = self.velocity.dot(offset.normalize_or_zero()).max(0.0);
        if let Some(profile) = playback.braking()
            && screen_speed > 1.0
            && waypoint == point
            && distance <= profile.distance(screen_speed)
            && (env.areas.is_empty()
                || env
                    .areas
                    .iter()
                    .any(|area| area.contains(self.position) && area.contains(point)))
        {
            self.stop = Some(Stop {
                origin: self.position,
                target: point,
                elapsed: 0.0,
                profile,
                follow_cursor: (travel == Travel::Follow).then_some(env.cursor),
            });
            self.target = None;
            self.speed = 0.0;
            playback.event(Event::Walk(false));
            return;
        }
        if distance <= 0.12 && waypoint == point {
            self.position = waypoint;
            self.target = None;
            self.speed = 0.0;
            if travel == Travel::Return {
                self.gaze_placement_yaw = None;
                self.gaze_turn = false;
                self.gaze_target = None;
                self.return_turn = true;
                self.turn_home(dt, playback);
            } else {
                self.finish_walk(playback);
            }
            return;
        }
        if distance <= f32::EPSILON {
            return;
        }
        let path = self
            .ground
            .map_or(offset, |view| view.ground_vector(self.position, offset));
        let remaining = path.length();
        let direction = path.normalize_or_zero();
        let top_speed = self.ground.map_or(fallback_speed, |_| {
            0.792
                * 1.2
                * self.zoom
                * if playback.mode() == Mode::Battle {
                    3.0
                } else {
                    1.0
                }
        });
        let acceleration = top_speed * 5.0;
        let maximum = if waypoint == point {
            top_speed.min((remaining * acceleration * 2.0).sqrt())
        } else {
            top_speed
        };
        self.speed += (maximum - self.speed).clamp(-acceleration * dt, acceleration * dt);
        let heading = if travel == Travel::Follow && waypoint == point {
            let direct = direction.to_angle();
            let previous = self.follow_heading.unwrap_or(direct);
            let response = (0.25 * remaining / top_speed).clamp(0.016, 0.12);
            let next = wrap(previous + wrap(direct - previous) * -(-dt / response).exp_m1());
            self.follow_heading = Some(next);
            if remaining > self.speed * dt * 2.0 {
                Vec2::from_angle(next)
            } else {
                direction
            }
        } else {
            self.follow_heading = None;
            direction
        };
        let stride = (self.speed * dt).min(remaining) * heading.dot(direction).clamp(0.0, 1.0);
        let world_step = heading * stride;
        let step = if stride <= f32::EPSILON {
            Vec2::ZERO
        } else {
            self.ground.map_or(world_step, |view| {
                view.screen_vector(self.position, world_step)
            })
        };
        if playback.mode() == Mode::Battle
            && let Some(travel_heading) = self.velocity.try_normalize()
            && self.jump_across_boundary(travel_heading, waypoint, radius, env, playback)
        {
            return;
        }
        let allowed = |candidate| {
            env.areas.is_empty() || env.areas.iter().any(|area| area.contains(candidate))
        };
        let traveled = step.try_normalize().map_or(Vec2::ZERO, |intent| {
            self.steering.step(
                WalkStep {
                    id: self.id,
                    at: self.position,
                    radius,
                    intent,
                    distance: step.length(),
                    dt,
                    peers: env.peers,
                },
                allowed,
            )
        });
        let moving = traveled.length_squared() > 0.0;
        let turned = if moving {
            self.ground
                .map_or(traveled, |view| view.ground_vector(self.position, traveled))
        } else {
            heading
        };
        let mut travel_scale = 1.0;
        if (moving || travel == Travel::Follow) && turned.length_squared() > 1.0e-8 {
            self.gaze_placement_yaw = None;
            let heading = angle_to(turned);
            let turn = wrap(heading - self.yaw);
            let turn_limit = 240.0_f32.to_radians() * dt;
            self.yaw =
                wrap(self.yaw + (turn * -(-dt / 0.10).exp_m1()).clamp(-turn_limit, turn_limit));
            if travel == Travel::Follow {
                // Turn into the collision-checked direction before taking a stride.
                travel_scale = wrap(heading - self.yaw).cos().max(0.0);
            }
        }
        self.position += traveled * travel_scale;
        if self.target.is_some() && (moving || travel == Travel::Follow) {
            self.gait_hold = 0.18;
            playback.event(Event::Walk(true));
        } else {
            self.finish_walk(playback);
        }
    }

    fn turn_home(&mut self, dt: f32, playback: &mut Playback) {
        let delta = wrap(-self.yaw);
        let limit = 240.0_f32.to_radians() * dt;
        let step = (delta * -(-14.0 * dt).exp_m1()).clamp(-limit, limit);
        self.yaw = wrap(self.yaw + step);
        self.return_turn = self.yaw.abs() > 0.001;
        if !self.return_turn {
            self.yaw = 0.0;
        }
        playback.cafe_turn(self.return_turn);
    }

    fn finish_walk(&self, playback: &mut Playback) {
        if playback.mode() == Mode::Cafe {
            playback.cafe_turn(self.gait_hold > 0.0);
        } else {
            playback.event(Event::Walk(false));
        }
    }

    fn jump_across_boundary(
        &mut self,
        heading: Vec2,
        target: Vec2,
        radius: f32,
        env: &Environment<'_>,
        playback: &mut Playback,
    ) -> bool {
        if env.areas.len() < 2 && env.windows.is_empty() {
            return false;
        }
        let Some(duration) = playback
            .jump_duration()
            .filter(|duration| *duration >= 0.05)
        else {
            return false;
        };
        let ahead = heading.dot(target - self.position);
        let speed = self.velocity.length();
        let jump_distance = speed * duration;
        if ahead <= 1.0 || speed <= 1.0 {
            return false;
        }
        let screen_edge = env
            .areas
            .iter()
            .find(|area| area.contains(self.position))
            .filter(|area| !area.contains(target))
            .and_then(|area| {
                visible_edge(
                    self.position,
                    heading,
                    jump_distance * 0.5,
                    std::slice::from_ref(area),
                )
            });
        let max_window_travel = jump_distance.min(ahead);
        let window_edge =
            visible_edge(self.position, heading, max_window_travel * 0.5, env.windows);
        let crossing = match (screen_edge, window_edge) {
            (Some(screen), Some(window)) => screen.min(window),
            (Some(edge), None) | (None, Some(edge)) => edge,
            _ => return false,
        };
        let velocity = if screen_edge == Some(crossing) {
            speed
        } else {
            max_window_travel / duration
        };
        let animation_offset = (duration * 0.5 - crossing / velocity).max(0.0);
        let remaining = duration - animation_offset;
        let landing = self.position + heading * (velocity * remaining);
        let valid_landing = env.areas.is_empty()
            || env.areas.iter().any(|area| {
                area.project(landing, radius, self.screen_scale)
                    .distance_squared(landing)
                    < 0.1
            });
        let clearance = env.peers.iter().all(|peer| {
            let spacing = radius + peer.radius;
            clears_peer(self.position, landing, peer.center, spacing)
                && peer
                    .landing
                    .is_none_or(|reserved| clears_peer(self.position, landing, reserved, spacing))
        });
        if !valid_landing || !clearance {
            return false;
        }
        if !playback.start_jump(animation_offset) {
            return false;
        }
        self.jump = Some(Jump {
            start: self.position,
            landing,
            yaw: angle_to(
                self.ground
                    .map_or(heading, |view| view.ground_vector(self.position, heading)),
            ),
            elapsed: 0.0,
            duration: remaining,
        });
        true
    }

    fn look(&mut self, dt: f32, body: f32, env: &Environment<'_>, playback: &mut Playback) {
        if !env.tracks_pointer(env.cursor) {
            self.gaze_target = None;
            self.gaze_turn = false;
            self.finish_walk(playback);
            return;
        }
        // Animated eye positions must not steer the whole pet with a stationary pointer.
        if self.gaze_target.as_ref().is_some_and(|target| {
            target.cursor != env.cursor
                || target.anchor != self.position
                || target.zoom != self.zoom
                || (!target.has_eyes && env.eyes.is_some())
        }) {
            self.gaze_target = None;
        }
        let offset = self
            .gaze_target
            .get_or_insert_with(|| GazeTarget {
                cursor: env.cursor,
                anchor: self.position,
                zoom: self.zoom,
                has_eyes: env.eyes.is_some(),
                offset: env.cursor - env.eyes.unwrap_or(self.position),
            })
            .offset;
        if self.settings.look == Look::Off
            || !offset.is_finite()
            || offset.length_squared() < (body * 0.12).powi(2)
        {
            self.gaze_turn = false;
            self.finish_walk(playback);
            return;
        }
        let delta = wrap(angle_to(Vec2::new(offset.x, offset.y * 0.65)) - self.yaw);
        let limit = 240.0_f32.to_radians() * dt;
        let step = match self.settings.look {
            Look::Smooth => (delta * -(-14.0 * dt).exp_m1()).clamp(-limit, limit),
            Look::Threshold => {
                self.gaze_turn |= delta.abs() >= 30.0_f32.to_radians();
                if self.gaze_turn {
                    delta.clamp(-limit, limit)
                } else {
                    0.0
                }
            }
            Look::Off => 0.0,
        };
        if step.abs() > f32::EPSILON {
            // Looking at the pointer changes facing only. Keep the heading of
            // the last actual placement even after the turn has finished.
            self.gaze_placement_yaw.get_or_insert(self.yaw);
            self.yaw = wrap(self.yaw + step);
        }
        self.gaze_turn &= (step - delta).abs() > 1.0e-4;
        if self.gaze_turn {
            self.gait_hold = 0.18;
        }
        self.finish_walk(playback);
    }

    fn random(&mut self) -> f32 {
        self.random = self
            .random
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1);
        (self.random >> 40) as f32 / (1_u32 << 24) as f32
    }
}

fn route_gap(body: f32, playback: &Playback) -> f32 {
    if playback.mode() == Mode::Battle {
        (body * 1.8 * playback.jump_duration().unwrap_or(0.0) - body).max(0.0)
    } else {
        0.0
    }
}

fn project(point: Vec2, radius: f32, scale: f32, areas: &[WorkArea]) -> Vec2 {
    areas
        .iter()
        .map(|area| area.project(point, radius, scale))
        .min_by(|a, b| {
            a.distance_squared(point)
                .total_cmp(&b.distance_squared(point))
        })
        .unwrap_or(point)
}

fn visible_edge(start: Vec2, heading: Vec2, distance: f32, windows: &[WorkArea]) -> Option<f32> {
    let front = |point| windows.iter().position(|area| area.contains(point));
    let mut nearest = f32::INFINITY;
    for (index, area) in windows.iter().enumerate() {
        for axis in 0..2 {
            if heading[axis].abs() < 0.001 {
                continue;
            }
            let other = 1 - axis;
            for side in [area.min[axis], area.max[axis]] {
                let crossing = (side - start[axis]) / heading[axis];
                if !(0.0..=distance.min(nearest)).contains(&crossing) {
                    continue;
                }
                let edge = start + heading * crossing;
                if !(area.min[other]..area.max[other]).contains(&edge[other]) {
                    continue;
                }
                let before = front(edge - heading * 0.25);
                let after = front(edge + heading * 0.25);
                if before != after && (before == Some(index) || after == Some(index)) {
                    nearest = crossing;
                }
            }
        }
    }
    nearest.is_finite().then_some(nearest)
}

fn angle_to(offset: Vec2) -> f32 {
    offset.x.atan2(offset.y)
}

fn wrap(angle: f32) -> f32 {
    (angle + PI).rem_euclid(TAU) - PI
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Model;

    #[test]
    fn a_window_jump_ending_in_follow_range_lands_directly_in_the_stop_pose() {
        let model = Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap();
        let start = Vec2::new(798.0, 300.0);
        let landing = Vec2::new(800.0, 300.0);
        let dt = 1.0 / 125.0;
        let env = Environment {
            cursor: Vec2::new(1100.0, 300.0),
            eyes: None,
            idle: 0.0,
            active: 6.0,
            areas: &[],
            windows: &[],
            peers: &[],
        };
        // Alternate between reaching the exact destination and landing just
        // inside the follow band while the stored waypoint is two pixels away.
        for waypoint in [landing, landing + Vec2::new(2.0, 0.0)] {
            let mut player = Playback::new(&model, Mode::Battle, 1);
            let mut motion = Motion::new(start, 1);
            motion.settings.following = true;
            assert!(player.start_jump(player.jump_duration().unwrap() - dt));
            motion.jump = Some(Jump {
                start,
                landing,
                yaw: std::f32::consts::FRAC_PI_2,
                elapsed: 0.0,
                duration: dt,
            });
            motion.target = Some((Travel::Follow, waypoint));
            motion.tick(dt, 100.0, &env, &mut player);
            assert_eq!(motion.position, landing);
            assert_eq!(player.clip_name(), Some("Move_End_Normal"));
            assert!(motion.target.is_none());
        }
    }

    #[test]
    fn roaming_chooses_a_complete_trip_from_a_corner() {
        let reisa = Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap();
        let player = Playback::new(&reisa, Mode::Cafe, 1);
        let areas = [WorkArea {
            min: Vec2::ZERO,
            max: Vec2::new(1200.0, 800.0),
        }];
        let start = Vec2::new(1150.0, 794.0);
        let env = Environment {
            cursor: Vec2::new(1199.0, 793.0),
            eyes: None,
            idle: 60.0,
            active: 0.0,
            areas: &areas,
            windows: &[],
            peers: &[],
        };
        for seed in 1..32 {
            let mut motion = Motion::new(start, seed);
            motion.settings.walk_distance_jitter = 0.0;
            motion.wander(100.0, &env, false, &player);
            let Some((Travel::Wander, destination)) = motion.target else {
                panic!("seed {seed} found no inward trip");
            };
            assert!(
                (destination.distance(start) - 500.0).abs() < 0.01,
                "seed {seed}: {destination:?}"
            );
            assert_eq!(areas[0].project(destination, 50.0, 1.0), destination);
        }
    }

    #[test]
    fn pointers_outside_work_area_suspend_follow_and_gaze_until_the_pointer_returns() {
        let reisa = Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap();
        let areas = [WorkArea {
            min: Vec2::ZERO,
            max: Vec2::new(1200.0, 800.0),
        }];
        let start = Vec2::new(1100.0, 794.0);
        for look in [Look::Smooth, Look::Threshold] {
            let mut motion = Motion::new(start, 1);
            motion.follow_settings(true, 0.0, 0.5);
            motion.settings.wandering = false;
            motion.settings.look = look;
            let mut player = Playback::new(&reisa, Mode::Cafe, 1);
            let mut env = Environment {
                cursor: Vec2::new(1190.0, 600.0),
                eyes: Some(start - Vec2::Y * 125.0),
                idle: 0.0,
                active: 6.0,
                areas: &areas,
                windows: &[],
                peers: &[],
            };
            motion.tick(0.008, 100.0, &env, &mut player);
            assert!(matches!(motion.target, Some((Travel::Follow, _))));
            let stopped = motion.position;
            let yaw = motion.yaw;
            for cursor in [Vec2::new(1200.0, 600.0), Vec2::new(1190.0, 800.0)] {
                env.cursor = cursor;
                for _ in 0..30 {
                    motion.tick(0.008, 100.0, &env, &mut player);
                }
                assert!(motion.target.is_none(), "{cursor:?}");
                assert_eq!(motion.position, stopped);
                assert_eq!(motion.yaw, yaw);
            }
            env.cursor = Vec2::new(1190.0, 600.0);
            env.active = 0.0;
            motion.tick(0.008, 100.0, &env, &mut player);
            assert!(matches!(motion.target, Some((Travel::Follow, _))));
            motion.follow_settings(false, 0.0, 0.5);
            env.active = 6.0;
            let yaw = motion.yaw;
            motion.tick(0.008, 100.0, &env, &mut player);
            assert_ne!(motion.yaw, yaw);
        }
    }

    #[test]
    fn tracking_stays_active_across_shared_monitor_edges() {
        let areas = [
            WorkArea {
                min: Vec2::new(-900.0, 0.0),
                max: Vec2::new(0.0, 800.0),
            },
            WorkArea {
                min: Vec2::new(0.0, 100.0),
                max: Vec2::new(1200.0, 700.0),
            },
        ];
        let env = Environment {
            cursor: Vec2::ZERO,
            eyes: None,
            idle: 0.0,
            active: 6.0,
            areas: &areas,
            windows: &[],
            peers: &[],
        };
        for x in [-1.0, 0.0] {
            assert!(env.tracks_pointer(Vec2::new(x, 400.0)));
            assert!(!env.tracks_pointer(Vec2::new(x, 750.0)));
        }
        for point in [
            Vec2::new(-900.0, 400.0),
            Vec2::new(-200.0, 0.0),
            Vec2::new(400.0, 699.0),
        ] {
            assert!(!env.tracks_pointer(point), "{point:?}");
        }
    }

    #[test]
    fn enlarged_model_can_wander_inward_after_a_corner_drop() {
        let reisa = Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap();
        let mut player = Playback::new(&reisa, Mode::Cafe, 1);
        let area = WorkArea {
            min: Vec2::ZERO,
            max: Vec2::new(2560.0, 1380.0),
        };
        let mut motion = Motion::new(Vec2::new(2000.0, 1000.0), 1).with_model_bounds(&reisa);
        motion.zoom = 1.65;
        motion.screen_scale(1.25);
        motion.drag_start(&mut player);
        motion.drag_to(area.max);
        let view = DesktopView::new(&[area], motion.position, motion.zoom).unwrap();
        let body = view.body_width(reisa.body_width_ratio());
        motion.drag_end(body, &[area], &mut player);
        motion.desktop_view(Some(view));
        let start = motion.position;
        let env = Environment {
            cursor: area.max - Vec2::ONE,
            eyes: None,
            idle: 60.0,
            active: 0.0,
            areas: &[area],
            windows: &[],
            peers: &[],
        };
        for _ in 0..325 {
            motion.tick(0.008, body, &env, &mut player);
            assert!(area.contains(motion.position));
            assert!(motion.position.x <= start.x && motion.position.y <= start.y);
        }
        assert!(motion.position.distance(start) > 50.0);
    }

    #[test]
    fn diagonal_retarget_keeps_ground_speed_and_does_not_move_away() {
        let reisa = Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap();
        let mut player = Playback::new(&reisa, Mode::Cafe, 1);
        let areas = [WorkArea {
            min: Vec2::ZERO,
            max: Vec2::new(1920.0, 1040.0),
        }];
        let mut motion = Motion::new(Vec2::new(640.0, 580.0), 1);
        let view = DesktopView::new(&areas, motion.position, 1.0).unwrap();
        motion.desktop_view(Some(view));
        let env = Environment {
            cursor: Vec2::ZERO,
            eyes: None,
            idle: 0.0,
            active: 6.0,
            areas: &areas,
            windows: &[],
            peers: &[],
        };
        let initial = Vec2::new(1500.0, 580.0);
        let dt = 0.008;
        for _ in 0..80 {
            motion.walk(dt, 100.0, &env, Travel::Follow, initial, &mut player);
        }
        for side in [1.0, -1.0] {
            let goal =
                motion.position + view.screen_vector(motion.position, Vec2::new(side * 2.0, 14.0));
            for _ in 0..40 {
                let before = motion.position;
                motion.walk(dt, 100.0, &env, Travel::Follow, goal, &mut player);
                let delta = view.ground_vector(before, motion.position - before);
                let towards_goal = view.ground_vector(before, goal - before);
                assert!(
                    delta.length() / dt <= 1.05,
                    "unexpected ground speed {}",
                    delta.length() / dt
                );
                assert!(delta.dot(towards_goal) >= -1e-4);
            }
        }
    }
}
