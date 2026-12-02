use ba_desktop_pets_core::{
    Action, DesktopView, Environment, Event, Look, Mode, Model, Motion, Outline, Playback,
    Sampling, View, WorkArea,
};
use glam::Vec2;
use std::{env, fs, path::PathBuf, sync::OnceLock};

fn reisa() -> &'static Model {
    static MODEL: OnceLock<Model> = OnceLock::new();
    MODEL.get_or_init(|| Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap())
}

fn advance(player: &mut Playback, seconds: f32) {
    for _ in 0..(seconds * 125.0).ceil() as usize {
        player.tick(1.0 / 125.0);
    }
}

fn glb(document: &serde_json::Value, binary: &[u8]) -> Vec<u8> {
    let mut json = serde_json::to_vec(document).unwrap();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut bytes = b"glTF\x02\x00\x00\x00".to_vec();
    bytes.extend_from_slice(&((28 + json.len() + binary.len()) as u32).to_le_bytes());
    bytes.extend_from_slice(&(json.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"JSON");
    bytes.extend_from_slice(&json);
    bytes.extend_from_slice(&(binary.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"BIN\x00");
    bytes.extend_from_slice(binary);
    bytes
}

#[test]
fn loads_normalized_quantized_positions() {
    let document = serde_json::json!({
        "asset":{"version":"2.0"},
        "extensionsUsed":["KHR_mesh_quantization"],
        "extensionsRequired":["KHR_mesh_quantization"],
        "buffers":[{"byteLength":24}],
        "bufferViews":[{"buffer":0,"byteLength":24,"byteStride":8,"target":34962}],
        "accessors":[{"bufferView":0,"componentType":5122,"count":3,"type":"VEC3",
            "normalized":true,"min":[-32768,0,0],"max":[32767,32767,0]}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
        "nodes":[{"mesh":0}], "scenes":[{"nodes":[0]}], "scene":0
    });
    let positions = [
        [i16::MIN, 0, 0, 0],
        [i16::MAX, 0, 0, 0],
        [0, i16::MAX, 0, 0],
    ];
    let buffer: Vec<_> = positions
        .into_iter()
        .flatten()
        .flat_map(i16::to_le_bytes)
        .collect();
    let model = Model::load(&glb(&document, &buffer)).unwrap();
    assert_eq!(model.bounds().min.x, -1.0);
    assert_eq!(model.bounds().max.y, 1.0);
}

#[test]
fn aliased_battle_clips_stay_in_the_same_family() {
    let bytes = include_bytes!("../../../assets/Reisa.glb");
    let original_json = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let mut doc: serde_json::Value =
        serde_json::from_slice(&bytes[20..20 + original_json]).unwrap();
    for clip in doc["animations"].as_array_mut().unwrap() {
        let name = clip["name"].as_str().unwrap();
        if let Some(suffix) = name.strip_prefix("Normal_") {
            clip["name"] = format!("Riding_{suffix}").replace("Start", "Strat").into();
        } else if name.starts_with("Stand_") || name.starts_with("Kneel_") {
            clip["name"] = format!("FX_{name}").into();
        }
    }
    let payload = &bytes[28 + original_json..];
    let model = Model::load(&glb(&doc, payload)).unwrap();
    let mut player = Playback::new(&model, Mode::Battle, 1);
    assert_eq!(player.mode(), Mode::Battle);
    assert_eq!(player.clip_name(), Some("Riding_Idle"));
    player.event(Event::Attack(true));
    assert_eq!(player.clip_name(), Some("Riding_Attack_Strat"));
    player.event(Event::Attack(false));
    player.event(Event::Reload);
    for _ in 0..900 {
        if player.action() == Action::Reload {
            break;
        }
        player.tick(0.008);
    }
    assert_eq!(player.clip_name(), Some("Riding_Reload"));
}

#[test]
fn closing_a_window_during_a_jump_plays_victory_after_landing() {
    let mut player = Playback::new(reisa(), Mode::Battle, 6);
    player.event(Event::Jump);
    player.event(Event::Victory);
    player.event(Event::Attack(true));
    player.event(Event::Attack(false));
    assert_eq!(player.clip_name(), Some("Move_Jump"));
    while player.action() == Action::Jump {
        player.tick(0.125);
    }
    assert_eq!(player.clip_name(), Some("Victory_Start"));
}

#[test]
fn every_reference_animation_produces_a_visible_pose() {
    let model = reisa();
    let clips: Vec<_> = model.clips().collect();
    assert_eq!(clips.len(), 25);
    let mut frame = vec![0; 96 * 96 * 4];
    for (index, (name, length)) in clips.into_iter().enumerate() {
        for time in [0.0, length * 0.37, length] {
            let sample = Some((index, time));
            assert!(model.pose(sample).bounds.valid(), "{name} at {time}");
            model
                .render(sample, View::default(), 96, &mut frame)
                .unwrap();
            assert!(
                frame.chunks_exact(4).any(|pixel| pixel[3] > 0),
                "{name} at {time}"
            );
            assert!(
                frame.chunks_exact(4).any(|pixel| pixel[3] == 0),
                "{name} at {time}"
            );
        }
    }
}

#[test]
fn reisa_is_the_default_asset_and_supports_all_three_modes() {
    use ba_desktop_pets_core::default_model;
    assert_eq!(default_model().file, "Reisa.glb");
    let model = Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap();
    let playback = Playback::new(&model, Mode::Battle, 1);
    assert_eq!(playback.clip_name(), Some("Normal_Idle"));
    for mode in [Mode::Cafe, Mode::Battle, Mode::Formation] {
        assert!(playback.supports(mode));
    }
    let clips: Vec<_> = model.clips().collect();
    assert_eq!(clips.len(), 25);
    for (index, (name, duration)) in clips.into_iter().enumerate() {
        assert!(
            model.pose(Some((index, duration * 0.4))).bounds.valid(),
            "{name}"
        );
    }
}

#[test]
fn desktop_projection_keeps_the_reference_model_height() {
    let model = reisa();
    let clip = model
        .clips()
        .position(|(name, _)| name == "Cafe_Idle")
        .unwrap();
    let screen = WorkArea {
        min: Vec2::ZERO,
        max: Vec2::new(2560.0, 1390.0),
    };
    let camera = DesktopView::new(&[screen], screen.max * Vec2::new(0.72, 0.83), 1.0).unwrap();
    let side = camera.surface_size();
    let view = View {
        desktop: Some(camera),
        pitch: -5.0_f32.to_radians(),
        outline: Outline::Mesh(0.6),
        ..View::default()
    };
    let mut pixels = vec![0; side as usize * side as usize * 4];
    model
        .render(Some((clip, 0.3)), view, side, &mut pixels)
        .unwrap();
    let contains_character = |row: &[u8]| row.chunks_exact(4).any(|pixel| pixel[3] >= 16);
    let mut rows = pixels.chunks_exact(side as usize * 4);
    let first = rows.clone().position(contains_character).unwrap();
    let last = rows.rposition(contains_character).unwrap();
    assert!(
        (359..=367).contains(&(last - first + 1)),
        "character height {}",
        last - first + 1
    );
}

#[test]
fn imported_models_render_when_a_compatibility_directory_is_configured() {
    let Some(directory) = env::var_os("BA_DESKTOP_PETS_IMPORT_CHECK_DIR") else {
        return;
    };
    let paths: Vec<_> = fs::read_dir(PathBuf::from(directory))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("glb"))
        })
        .collect();
    assert!(
        !paths.is_empty(),
        "compatibility directory contains no GLB assets"
    );
    let mut frame = vec![0; 70 * 70 * 4];
    for file in paths {
        let model = Model::load(&fs::read(&file).unwrap())
            .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
        #[cfg(windows)]
        let mut gpu = env::var_os("BA_DESKTOP_PETS_IMPORT_OPENGL").map(|_| {
            ba_desktop_pets_core::GpuRenderer::new(&model)
                .unwrap_or_else(|error| panic!("{}: {error}", file.display()))
        });
        for (index, (name, duration)) in model.clips().enumerate() {
            let view = View {
                sampling: Sampling::Economy,
                ..View::default()
            };
            model
                .render(Some((index, duration * 0.45)), view, 70, &mut frame)
                .unwrap();
            assert!(
                frame.chunks_exact(4).any(|pixel| pixel[3] > 0),
                "{}: {name}, rest {:?}, pose {:?}",
                file.display(),
                model.bounds(),
                model.pose(Some((index, duration * 0.45))).bounds,
            );
            #[cfg(windows)]
            if let Some(renderer) = &mut gpu {
                renderer
                    .render(
                        &model,
                        Some((index, duration * 0.45)),
                        None,
                        view,
                        70,
                        &mut frame,
                    )
                    .unwrap_or_else(|error| panic!("{}: {name}: {error}", file.display()));
                assert!(
                    frame.chunks_exact(4).any(|pixel| pixel[3] > 0),
                    "OpenGL {}: {name}",
                    file.display()
                );
            }
        }
    }
}

#[test]
fn cafe_frames_change_with_time_and_view() {
    let model = reisa();
    let (clip, (_, length)) = model
        .clips()
        .enumerate()
        .find(|(_, (name, _))| *name == "Cafe_Reaction")
        .unwrap();
    let mut a = vec![0; 128 * 128 * 4];
    let mut b = a.clone();
    model
        .render(Some((clip, 0.0)), View::default(), 128, &mut a)
        .unwrap();
    model
        .render(Some((clip, length * 0.62)), View::default(), 128, &mut b)
        .unwrap();
    assert_ne!(a, b);
    model
        .render(
            Some((clip, 0.0)),
            View {
                yaw: 0.7,
                ..View::default()
            },
            128,
            &mut b,
        )
        .unwrap();
    assert_ne!(a, b);
}

#[test]
fn three_sampling_levels_and_outline_render_distinct_frames() {
    let model = reisa();
    let mut economy = vec![0; 127 * 127 * 4];
    let mut balanced = economy.clone();
    let mut clear = economy.clone();
    let mut outline = economy.clone();
    for (sampling, lines, image) in [
        (Sampling::Economy, Outline::Off, &mut economy),
        (Sampling::Balanced, Outline::Off, &mut balanced),
        (Sampling::Clear, Outline::Off, &mut clear),
        (Sampling::Clear, Outline::Mesh(0.6), &mut outline),
    ] {
        let view = View {
            sampling,
            outline: lines,
            ..View::default()
        };
        model.render(Some((1, 0.25)), view, 127, image).unwrap();
        assert!(
            image
                .chunks_exact(4)
                .all(|pixel| pixel[..3].iter().all(|channel| *channel <= pixel[3]))
        );
    }
    assert_ne!(economy, balanced);
    assert_ne!(balanced, clear);
    assert_ne!(clear, outline);
}

#[cfg(windows)]
#[test]
fn opengl_renders_and_resolves_real_model_coverage() {
    use ba_desktop_pets_core::GpuRenderer;
    let model = reisa();
    let mut renderer = GpuRenderer::new(model).expect("An OpenGL 3.3 driver must be available");
    let mut economy = vec![0; 128 * 128 * 4];
    let mut balanced = economy.clone();
    let mut clear = economy.clone();
    let mut reference = economy.clone();
    let pose = Some((1, 0.25));
    model
        .render(
            pose,
            View {
                sampling: Sampling::Economy,
                ..View::default()
            },
            128,
            &mut reference,
        )
        .unwrap();
    for (sampling, frame) in [
        (Sampling::Economy, &mut economy),
        (Sampling::Balanced, &mut balanced),
        (Sampling::Clear, &mut clear),
    ] {
        let (_, samples) = renderer
            .render(
                model,
                pose,
                None,
                View {
                    sampling,
                    ..View::default()
                },
                128,
                frame,
            )
            .unwrap();
        println!(
            "{:?} uses {samples} samples on {}",
            sampling,
            renderer.renderer_name()
        );
        assert!([1, 2, 4].contains(&samples) && samples <= sampling.msaa());
        let covered = frame
            .chunks_exact(4)
            .zip(reference.chunks_exact(4))
            .filter(|(actual, expected)| actual[3] > 64 && expected[3] > 64)
            .count();
        let expected = reference
            .chunks_exact(4)
            .filter(|pixel| pixel[3] > 64)
            .count();
        assert!(
            covered * 100 > expected * 90,
            "coverage {covered}, expected {expected}"
        );
        assert!(
            frame
                .chunks_exact(4)
                .all(|pixel| pixel[..3].iter().all(|channel| *channel <= pixel[3]))
        );
    }
    assert_ne!(economy, balanced);
    assert_ne!(balanced, clear);
    assert!(
        clear
            .chunks_exact(4)
            .any(|pixel| (1..255).contains(&pixel[3]))
    );
}

#[test]
fn react_lift_skill_cycle_and_inspection_use_expected_clips() {
    let mut player = Playback::new(reisa(), Mode::Cafe, 42);
    assert_eq!(player.clip_name(), Some("Cafe_Idle"));
    player.event(Event::Click);
    assert_eq!(player.clip_name(), Some("Cafe_Reaction"));
    player.event(Event::Skill);
    assert_eq!(player.clip_name(), Some("Exs"));
    player.event(Event::CycleMode);
    assert_eq!(player.clip_name(), Some("Normal_Idle"));
    player.event(Event::CycleMode);
    assert_eq!(player.clip_name(), Some("Formation_Idle"));
    player.event(Event::Click);
    assert_eq!(player.clip_name(), Some("Formation_Idle"));
    player.event(Event::Lift);
    assert_eq!(player.clip_name(), Some("Formation_Pickup"));
    player.event(Event::Drop);
    assert_eq!(player.clip_name(), Some("Formation_Idle"));
    player.event(Event::Skill);
    advance(&mut player, 12.0);
    assert_eq!(player.clip_name(), Some("Formation_Idle"));
    player.set_inspection(true);
    player.event(Event::Skill);
    player.event(Event::CycleMode);
    assert_eq!(player.mode(), Mode::Formation);
    assert_eq!(player.clip_name(), Some("Exs"));
    player.set_inspection(false);
    assert_eq!(player.clip_name(), Some("Formation_Idle"));
}

#[test]
fn battle_reload_waits_until_attack_finishes() {
    let mut player = Playback::new(reisa(), Mode::Battle, 42);
    player.event(Event::Attack(true));
    assert_eq!(player.clip_name(), Some("Normal_Attack_Start"));
    player.event(Event::Reload);
    assert_eq!(player.action(), Action::Attack);
    player.event(Event::Attack(false));
    let reload = (0..1000).find(|_| {
        player.tick(0.008);
        player.action() == Action::Reload
    });
    assert!(reload.is_some());
    assert_eq!(player.clip_name(), Some("Normal_Reload"));
    advance(&mut player, 8.0);
    assert_eq!(player.clip_name(), Some("Normal_Idle"));
}

#[test]
fn automatic_skill_resumes_the_attack_at_the_saved_time() {
    let mut player = Playback::new(reisa(), Mode::Battle, 42);
    player.event(Event::Attack(true));
    player.event(Event::Attack(false));
    advance(&mut player, 0.1);
    let saved = player.sample().unwrap();
    assert_eq!(player.action(), Action::Attack);
    player.event(Event::AutoSkill);
    assert_eq!(player.action(), Action::Skill);
    assert!((0..2000).any(|_| {
        player.tick(0.008);
        player.action() != Action::Skill
    }));
    let resumed = player.sample().unwrap();
    assert_eq!(resumed.clip, saved.clip);
    assert!((resumed.seconds - saved.seconds).abs() < 0.009);
}

#[test]
fn stationary_tracking_continues_while_input_is_quiet_and_pauses_in_menu() {
    for look in [Look::Smooth, Look::Threshold] {
        let origin = Vec2::new(540.0, 450.0);
        let mut motion = Motion::new(origin, 3);
        motion.settings.look = look;
        motion.settings.wandering = false;
        let mut player = Playback::new(reisa(), Mode::Cafe, 3);
        let target = |x| Environment {
            cursor: origin + Vec2::new(x, 0.0),
            eyes: Some(origin),
            idle: 120.0,
            active: 0.0,
            areas: &[],
            windows: &[],
            peers: &[],
        };
        for _ in 0..200 {
            motion.tick(0.008, 100.0, &target(200.0), &mut player);
        }
        assert!((motion.yaw - std::f32::consts::FRAC_PI_2).abs() < 0.001);
        let resting_yaw = motion.yaw;
        for step in 0..200 {
            let mut env = target(200.0);
            env.eyes = Some(origin + Vec2::new(0.0, (step as f32 * 0.3).sin() * 12.0));
            motion.tick(0.008, 100.0, &env, &mut player);
            assert_eq!(motion.yaw, resting_yaw);
        }
        motion.menu(true);
        for _ in 0..200 {
            motion.tick(0.008, 100.0, &target(-200.0), &mut player);
        }
        assert!(motion.yaw > 1.5);
        motion.menu(false);
        for _ in 0..200 {
            motion.tick(0.008, 100.0, &target(-200.0), &mut player);
        }
        assert!((motion.yaw + std::f32::consts::FRAC_PI_2).abs() < 0.001);
        assert_eq!(origin, motion.position);
    }
}

#[test]
fn follow_walks_to_the_middle_of_the_configured_range() {
    let mut player = Playback::new(reisa(), Mode::Cafe, 3);
    let mut motion = Motion::new(Vec2::new(100.0, 500.0), 3);
    motion.settings.following = true;
    let cursor = Vec2::new(900.0, 500.0);
    let areas = [WorkArea {
        min: Vec2::ZERO,
        max: Vec2::new(1200.0, 800.0),
    }];
    for step in 0..1400 {
        let env = Environment {
            cursor,
            eyes: None,
            idle: 0.0,
            active: if step <= 1 { 6.0 } else { 0.0 },
            areas: &areas,
            windows: &[],
            peers: &[],
        };
        motion.tick(0.008, 100.0, &env, &mut player);
    }
    assert!((motion.position.distance(cursor) - 300.0).abs() <= 1.0);
    assert_eq!(player.action(), Action::Idle);
}

#[test]
fn mouse_movement_resumes_following_after_a_pause_without_waiting_for_active_input() {
    let mut player = Playback::new(reisa(), Mode::Cafe, 3);
    let mut motion = Motion::new(Vec2::new(100.0, 500.0), 3);
    motion.settings.wandering = false;
    motion.follow_settings(true, 0.0, 1.0);
    let areas = [WorkArea {
        min: Vec2::ZERO,
        max: Vec2::new(1600.0, 800.0),
    }];
    let env = |x, idle, active| Environment {
        cursor: Vec2::new(x, 500.0),
        eyes: None,
        idle,
        active,
        areas: &areas,
        windows: &[],
        peers: &[],
    };
    for _ in 0..1000 {
        motion.tick(0.008, 100.0, &env(430.0, 0.0, 6.0), &mut player);
    }
    let stopped = motion.position;
    assert!(stopped.distance(Vec2::new(380.0, 500.0)) <= 1.0);
    for _ in 0..640 {
        motion.tick(0.008, 100.0, &env(430.0, 5.0, 0.0), &mut player);
    }
    assert_eq!(motion.position, stopped);
    for _ in 0..24 {
        motion.tick(0.008, 100.0, &env(740.0, 0.0, 0.0), &mut player);
    }
    assert!(
        motion.position.x > stopped.x + 3.0,
        "position stayed at {stopped:?}"
    );
}

#[test]
fn circling_a_nearby_pet_keeps_its_gait_phase_and_limits_turn_speed() {
    let origin = Vec2::new(1250.0, 1050.0);
    let eye = origin - Vec2::Y * 208.0;
    let areas = [WorkArea {
        min: Vec2::ZERO,
        max: Vec2::new(2560.0, 1380.0),
    }];
    let dt = 0.008;
    for look in [Look::Threshold, Look::Smooth] {
        for near in [0.0, 1.0] {
            let mut motion = Motion::new(origin, 1);
            motion.zoom = 1.26;
            motion.settings.look = look;
            motion.settings.wandering = false;
            motion.follow_settings(true, near, 5.0);
            motion.desktop_view(DesktopView::new(&areas, origin, motion.zoom));
            let mut player = Playback::new(reisa(), Mode::Cafe, 1);
            let mut clip = player.sample().unwrap().clip;
            let mut clip_changes = 0;
            for frame in 0..650 {
                let angle = frame as f32 * dt * 15.0;
                let cursor = eye + 95.0 * Vec2::from_angle(angle);
                let previous_yaw = motion.yaw;
                motion.tick(
                    dt,
                    175.0,
                    &Environment {
                        cursor,
                        eyes: Some(eye + motion.position - origin),
                        idle: 0.0,
                        active: 10.0,
                        areas: &areas,
                        windows: &[],
                        peers: &[],
                    },
                    &mut player,
                );
                let turn = (motion.yaw - previous_yaw + std::f32::consts::PI)
                    .rem_euclid(std::f32::consts::TAU)
                    - std::f32::consts::PI;
                assert!(turn.abs().to_degrees() <= 240.1 * dt);
                let next = player.sample().unwrap().clip;
                clip_changes += usize::from(next != clip);
                clip = next;
                if near == 0.0 {
                    assert_eq!(player.action(), Action::Idle);
                    assert_eq!(motion.position, origin);
                }
            }
            assert!(
                clip_changes <= 2,
                "near={near}: gait restarted {clip_changes} times"
            );
            assert!(motion.position.distance(origin) < 300.0);
        }
    }
}

#[test]
fn reversing_an_unfinished_cafe_transition_restarts_the_destination_clip() {
    let model = reisa();
    let mut player = Playback::new(model, Mode::Cafe, 1);
    player.event(Event::Walk(true));
    for _ in 0..65 {
        player.tick(0.008);
    }
    player.event(Event::Walk(false));
    player.tick(0.056);
    let before = player.sample().unwrap();
    player.event(Event::Walk(true));
    let after = player.sample().unwrap();
    assert_eq!(after.seconds, 0.0);
    assert_ne!(after.clip, before.clip);
    assert_eq!(player.transition().unwrap().from, before);
}

#[test]
fn resuming_input_on_the_taskbar_returns_to_the_manual_drop() {
    let mut player = Playback::new(reisa(), Mode::Cafe, 23);
    let areas = [WorkArea {
        min: Vec2::ZERO,
        max: Vec2::new(1400.0, 700.0),
    }];
    let mut motion = Motion::new(Vec2::new(700.0, 400.0), 7);
    motion.settings.look = Look::Off;
    motion.settings.walk_distance_jitter = 0.0;
    motion.settings.walk_interval = 20.0;
    motion.drag_start(&mut player);
    motion.drag_to(Vec2::new(700.0, 800.0));
    motion.drag_end(100.0, &areas, &mut player);
    let home = motion.position;
    let mut env = Environment {
        cursor: Vec2::new(900.0, 720.0),
        eyes: None,
        idle: 60.0,
        active: 0.0,
        areas: &areas,
        windows: &[],
        peers: &[],
    };
    for _ in 0..220 {
        motion.tick(0.008, 100.0, &env, &mut player);
    }
    assert!(motion.position.distance(home) > 20.0);
    let walking_clip = player.clip_name().unwrap().to_owned();
    env.idle = 0.0;
    let mut turned_in_place = false;
    for _ in 0..1200 {
        let before = motion.yaw;
        motion.tick(0.008, 100.0, &env, &mut player);
        let delta = motion.yaw - before;
        let step = delta.sin().atan2(delta.cos()).abs();
        assert!(
            step <= 240.0_f32.to_radians() * 0.008 + 1.0e-4,
            "return turn snapped by {step} radians"
        );
        if motion.position == home && player.action() == Action::Idle && motion.yaw.abs() > 0.001 {
            turned_in_place = true;
            assert_eq!(player.clip_name(), Some(walking_clip.as_str()));
        }
    }
    assert!(
        turned_in_place,
        "return must use the walking animation to turn in place"
    );
    assert!((motion.position - home).length() <= 1.0);
    assert_eq!(player.action(), Action::Idle);
    assert!(
        motion.yaw.abs() < 1.0e-4,
        "returned home facing {} radians instead of the screen",
        motion.yaw
    );
}

#[test]
fn following_at_the_rightmost_pixel_keeps_moving_inside_the_screen() {
    let areas = [WorkArea {
        min: Vec2::ZERO,
        max: Vec2::new(1200.0, 800.0),
    }];
    for mode in [Mode::Cafe, Mode::Battle] {
        let mut player = Playback::new(reisa(), mode, 23);
        let mut motion = Motion::new(Vec2::new(700.0, 400.0), 7);
        motion.settings.wandering = false;
        motion.settings.battle_walking = false;
        motion.settings.battle_skill_probability = 0.0;
        motion.settings.look = Look::Off;
        motion.follow_settings(true, 0.0, 0.5);
        let mut env = Environment {
            cursor: Vec2::new(1190.0, 400.0),
            eyes: None,
            idle: 0.0,
            active: 6.0,
            areas: &areas,
            windows: &[],
            peers: &[],
        };
        for _ in 0..30 {
            motion.tick(0.008, 100.0, &env, &mut player);
        }
        let before_edge = motion.position;
        env.cursor.x = 1199.0;
        for _ in 0..2000 {
            motion.tick(0.008, 100.0, &env, &mut player);
            assert!(
                motion.position.x <= 1150.001,
                "{mode:?}: character crossed the right boundary"
            );
        }
        assert!(
            motion.position.x > before_edge.x + 100.0,
            "{mode:?}: follow stopped at the rightmost pixel"
        );
        assert!(motion.position.x > 1100.0);
    }
}

#[test]
fn battle_follow_continues_after_the_cross_screen_jump() {
    let mut player = Playback::new(reisa(), Mode::Battle, 23);
    let mut motion = Motion::new(Vec2::new(200.0, 300.0), 3);
    motion.settings.following = true;
    motion.settings.battle_skill_probability = 0.0;
    let areas = [
        WorkArea {
            min: Vec2::ZERO,
            max: Vec2::new(500.0, 600.0),
        },
        WorkArea {
            min: Vec2::new(500.0, 0.0),
            max: Vec2::new(1400.0, 600.0),
        },
    ];
    let env = Environment {
        cursor: Vec2::new(1200.0, 300.0),
        eyes: None,
        idle: 0.0,
        active: 6.0,
        areas: &areas,
        windows: &[],
        peers: &[],
    };
    let mut jumped = false;
    let mut braking = false;
    for _ in 0..1000 {
        let before = motion.position;
        motion.tick(0.008, 100.0, &env, &mut player);
        jumped |= player.action() == Action::Jump;
        braking |= motion.position.distance_squared(before) > 0.0
            && player
                .clip_name()
                .is_some_and(|clip| clip.starts_with("Move_End_"));
    }
    assert!(jumped);
    assert!(braking);
    assert!((motion.position.x - 900.0).abs() < 2.0);
}

#[test]
fn battle_jumps_at_visible_window_edge_and_finishes_with_quick_menu_open() {
    let mut player = Playback::new(reisa(), Mode::Battle, 23);
    let mut motion = Motion::new(Vec2::new(200.0, 300.0), 3);
    motion.settings.following = true;
    motion.settings.battle_skill_probability = 0.0;
    let areas = [WorkArea {
        min: Vec2::ZERO,
        max: Vec2::new(1400.0, 700.0),
    }];
    let windows = [WorkArea {
        min: Vec2::new(500.0, 100.0),
        max: Vec2::new(1100.0, 650.0),
    }];
    let env = Environment {
        cursor: Vec2::new(1200.0, 300.0),
        eyes: None,
        idle: 0.0,
        active: 6.0,
        areas: &areas,
        windows: &windows,
        peers: &[],
    };
    assert!((0..1000).any(|_| {
        motion.tick(0.008, 100.0, &env, &mut player);
        player.action() == Action::Jump
    }));
    let before = motion.position;
    motion.menu(true);
    for _ in 0..200 {
        motion.tick(0.008, 100.0, &env, &mut player);
    }
    assert_ne!(player.action(), Action::Jump);
    assert!(motion.position.x >= 500.0 && motion.position.x > before.x);
}

#[test]
fn crossing_a_window_blends_the_landing_directly_into_running() {
    let model = reisa();
    let mut player = Playback::new(model, Mode::Battle, 23);
    let mut motion = Motion::new(Vec2::new(200.0, 300.0), 3);
    motion.settings.following = true;
    motion.settings.battle_skill_probability = 0.0;
    let windows = [WorkArea {
        min: Vec2::new(500.0, 100.0),
        max: Vec2::new(1100.0, 650.0),
    }];
    let env = Environment {
        cursor: Vec2::new(1200.0, 300.0),
        eyes: None,
        idle: 0.0,
        active: 6.0,
        areas: &[],
        windows: &windows,
        peers: &[],
    };
    let mut landed = false;
    for _ in 0..1000 {
        let from = player.sample().unwrap();
        let jumping = player.action() == Action::Jump;
        motion.tick(0.008, 100.0, &env, &mut player);
        if jumping && player.action() != Action::Jump {
            assert_eq!(player.clip_name(), Some("Move_Ing"));
            assert_eq!(player.transition().unwrap().from.clip, from.clip);
            landed = true;
            break;
        }
    }
    assert!(landed);
}

#[test]
fn a_turned_pet_lifts_face_forward_and_drops_six_pixels_above_the_taskbar() {
    let screen = WorkArea {
        min: Vec2::ZERO,
        max: Vec2::new(1400.0, 700.0),
    };
    for mode in [Mode::Cafe, Mode::Battle, Mode::Formation] {
        for (body, scale) in [(60.0, 1.0), (220.0, 1.5), (120.0, 2.0)] {
            let mut player = Playback::new(reisa(), mode, 23);
            let mut motion = Motion::new(Vec2::new(600.0, 300.0), 3);
            motion.inspection(true, &mut player);
            assert!(motion.rotate(Vec2::new(2.0, 1.0)));
            motion.drag_start(&mut player);
            assert_eq!(player.action(), Action::Lift);
            assert_eq!((motion.display_yaw(), motion.pitch), (0.0, 0.0));
            motion.screen_scale(scale);
            motion.drag_to(Vec2::new(600.0, 800.0));
            motion.drag_end(body, &[screen], &mut player);
            assert_eq!(player.action(), Action::Idle);
            assert_eq!(motion.position, Vec2::new(600.0, 700.0 - 6.0 * scale));
        }
    }
}

#[test]
fn battle_follow_brakes_inside_a_window_without_hopping_across_its_far_edge() {
    let mut player = Playback::new(reisa(), Mode::Battle, 23);
    let mut motion = Motion::new(Vec2::new(200.0, 300.0), 3);
    motion.settings.following = true;
    motion.settings.battle_skill_probability = 0.0;
    let windows = [WorkArea {
        min: Vec2::ZERO,
        max: Vec2::new(910.0, 700.0),
    }];
    let env = Environment {
        cursor: Vec2::new(1200.0, 300.0),
        eyes: None,
        idle: 0.0,
        active: 6.0,
        areas: &[],
        windows: &windows,
        peers: &[],
    };
    let mut started_braking = false;
    for _ in 0..1000 {
        let before = motion.position;
        let was_running = player.clip_name() == Some("Move_Ing");
        motion.tick(0.008, 100.0, &env, &mut player);
        if was_running
            && player
                .clip_name()
                .is_some_and(|clip| clip.starts_with("Move_End_"))
        {
            assert!(
                motion.position.x > before.x,
                "the first braking frame paused at {before:?}"
            );
            started_braking = true;
        }
        assert_ne!(player.action(), Action::Jump, "at {:?}", motion.position);
        assert!(motion.position.x <= 901.0);
    }
    assert!(started_braking);
    assert!((motion.position.x - 900.0).abs() <= 1.0);
}

#[test]
fn battle_follow_restarts_the_run_when_the_pointer_moves_during_a_stop() {
    for retarget_while_braking in [false, true] {
        let mut player = Playback::new(reisa(), Mode::Battle, 23);
        let mut motion = Motion::new(Vec2::new(200.0, 300.0), 3);
        motion.settings.following = true;
        motion.settings.battle_skill_probability = 0.0;
        let mut env = Environment {
            cursor: Vec2::new(1200.0, 300.0),
            eyes: None,
            idle: 0.0,
            active: 6.0,
            areas: &[],
            windows: &[],
            peers: &[],
        };
        let dt = 1.0 / 125.0;
        assert!((0..1000).any(|_| {
            let before = motion.position;
            motion.tick(dt, 100.0, &env, &mut player);
            player.clip_name() == Some("Move_End_Normal")
                && (motion.position != before) == retarget_while_braking
        }));
        let stop = player.sample().unwrap();
        let position = motion.position;
        env.cursor = Vec2::new(1700.0, 300.0);
        motion.tick(dt, 100.0, &env, &mut player);
        assert_eq!(
            player.clip_name(),
            Some("Move_Ing"),
            "at {position:?}, the pet moved {:?} while playing {:?}",
            motion.position - position,
            player.clip_name()
        );
        assert!(motion.position.x > position.x);
        assert_eq!(player.transition().unwrap().from, stop);
        for _ in 0..10 {
            motion.tick(dt, 100.0, &env, &mut player);
            assert_eq!(player.clip_name(), Some("Move_Ing"));
        }
    }
}

#[test]
fn magnified_animation_crops_on_the_physical_pixel_grid() {
    let model = Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap();
    let (clip, (_, duration)) = model
        .clips()
        .enumerate()
        .find(|(_, (name, _))| *name == "Cafe_Idle")
        .unwrap();
    let screen = WorkArea {
        min: Vec2::ZERO,
        max: Vec2::new(1920.0, 1040.0),
    };
    let camera = DesktopView::new(&[screen], Vec2::new(1100.0, 1034.0), 1.65).unwrap();
    let side = camera.surface_size() / 2;
    let mut pixels = vec![0; side as usize * side as usize * 4];
    let mut cropped = false;
    for sampling in [Sampling::Economy, Sampling::Balanced, Sampling::Clear] {
        for frame in 0..6 {
            let view = View {
                sampling,
                desktop: Some(camera),
                pitch: -5.0_f32.to_radians(),
                ..View::default()
            };
            let p = model
                .render(
                    Some((clip, duration * frame as f32 / 6.0)),
                    view,
                    side,
                    &mut pixels,
                )
                .unwrap();
            assert_eq!(p.offset, p.offset.round());
            cropped |= p.offset != Vec2::ZERO;
        }
    }
    assert!(cropped);
}

#[test]
fn displayed_walk_advances_evenly_between_simulation_ticks_and_across_loops() {
    let model = Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap();
    let mut playback = Playback::new(&model, Mode::Cafe, 1);
    playback.event(Event::Walk(true));
    assert_eq!(playback.clip_name(), Some("Cafe_Walk"));
    let duration = model
        .clips()
        .find(|(name, _)| *name == "Cafe_Walk")
        .unwrap()
        .1;
    let step = 1.0 / 125.0;
    let interval = 1.0 / 72.0;
    let mut simulated = 0;
    let mut previous = 0.0;
    let mut wrapped = false;
    for frame in 1..200 {
        let target = frame as f32 * interval;
        let steps = (target / step) as usize;
        for _ in simulated..steps {
            playback.tick(step);
        }
        simulated = steps;
        let sample = playback
            .sample_for_presentation(target - steps as f32 * step)
            .unwrap()
            .seconds;
        if frame >= 2 {
            let difference = (sample - previous).rem_euclid(duration);
            assert!(
                (difference - interval).abs() < 0.0001,
                "frame {frame}: advanced {difference:.6}s"
            );
            wrapped |= sample < previous;
        }
        previous = sample;
    }
    assert!(wrapped);
}

#[cfg(windows)]
#[test]
fn enlarged_koyuki_formation_keeps_the_whole_head_in_frame() {
    let Some(folder) = env::var_os("BA_DESKTOP_PETS_IMPORT_CHECK_DIR") else {
        return;
    };
    let Some(file) = fs::read_dir(PathBuf::from(folder))
        .unwrap()
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("Koyuki (Pajama)--")
        })
    else {
        return;
    };
    let model = Model::load(&fs::read(file.path()).unwrap()).unwrap();
    let mut renderer = ba_desktop_pets_core::GpuRenderer::new(&model).unwrap();
    let area = [WorkArea {
        min: Vec2::ZERO,
        max: Vec2::new(2560.0, 1390.0),
    }];
    let camera = DesktopView::new(&area, area[0].max * Vec2::new(0.72, 0.83), 1.65).unwrap();
    let view = View {
        desktop: Some(camera),
        sampling: Sampling::Economy,
        pitch: -5.0_f32.to_radians(),
        outline: Outline::Mesh(0.6),
        ..View::default()
    };
    let clip = model
        .clips()
        .position(|(name, _)| name == "Formation_Idle")
        .unwrap();
    let sample = Some((clip, 0.0));
    let mut fitted = Vec::new();
    let (_, _, side) = renderer
        .render_fit(
            &model,
            sample,
            None,
            view,
            camera.surface_size(),
            &mut fitted,
        )
        .unwrap();
    assert!(side > camera.surface_size());
    let mut reference = vec![0; 1536 * 1536 * 4];
    renderer
        .render(&model, sample, None, view, 1536, &mut reference)
        .unwrap();
    let count = |pixels: &[u8]| {
        pixels
            .chunks_exact(4)
            .filter(|pixel| pixel[3] >= 16)
            .count()
    };
    let fitted_count = count(&fitted);
    let reference_count = count(&reference);
    assert!(
        fitted_count.abs_diff(reference_count) < 100,
        "side {side}: fitted {fitted_count} pixels, reference {reference_count}"
    );
}

#[test]
fn walking_loop_uses_the_original_clip_keys_on_both_sides_of_the_wrap() {
    let model = Model::load(include_bytes!("../../../assets/Reisa.glb")).unwrap();
    let mut playback = Playback::new(&model, Mode::Cafe, 1);
    let duration = model
        .clips()
        .find(|(name, _)| *name == "Cafe_Walk")
        .unwrap()
        .1;
    playback.event(Event::Walk(true));
    let step = (duration - 0.0001) / 100.0;
    for _ in 0..100 {
        playback.tick(step);
    }
    let last = playback.sample().unwrap();
    assert!(last.seconds > duration - 0.001);
    let mut sampler = ba_desktop_pets_core::PoseSampler::default();
    let generation = playback.presentation_pose(0.0).generation;
    let side = 320;
    let area = [WorkArea {
        min: Vec2::ZERO,
        max: Vec2::new(1920.0, 1040.0),
    }];
    let view = View {
        desktop: DesktopView::new(&area, Vec2::new(1400.0, 980.0), 1.0),
        pitch: -5.0_f32.to_radians(),
        sampling: Sampling::Economy,
        ..View::default()
    };
    for time_ahead in [0.0, 0.005] {
        let request = playback.presentation_pose(time_ahead);
        assert_eq!(request.generation, generation);
        let pose = sampler.sample(&model, request, 0.005, false);
        let sample = request.sample.unwrap();
        assert!((sample.seconds - (last.seconds + time_ahead) % duration).abs() < 1e-6);
        let mut raw = Vec::new();
        let mut displayed = Vec::new();
        model
            .render_fit(
                Some((sample.clip, sample.seconds)),
                None,
                view,
                side,
                &mut raw,
            )
            .unwrap();
        model
            .render_pose_fit(&pose, view, side, &mut displayed)
            .unwrap();
        assert_eq!(raw, displayed);
    }
}
