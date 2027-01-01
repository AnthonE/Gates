//! Both plugins on one page: click the ground to throw an effect, 1–0 and
//! - = pick which.
//!
//! The page's options, for the tests and for anyone who doubts it:
//! `?auto=1` throws one of each in turn; `?stall=150` makes every frame that
//! many ms late; `?bevy_audio=1` plays the hum through Bevy's own audio;
//! `?speed=0.1` is slow motion.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_popfx::{Pop, PopFx, PopFxPlugin, Throw};
use bevy_worklet_audio::{Audio, Clip, Ear, LoopingSound, Sound, WorkletAudioPlugin};

#[derive(Resource)]
struct Opts {
    auto: bool,
    stall: f64,
    bevy_audio: bool,
    speed: f32,
}

impl Opts {
    fn read() -> Self {
        #[cfg(target_arch = "wasm32")]
        let all = web_sys::window()
            .and_then(|w| w.location().search().ok())
            .unwrap_or_default();
        #[cfg(not(target_arch = "wasm32"))]
        let all = std::env::args().skip(1).collect::<Vec<_>>().join("&");
        let get = |name: &str| {
            all.trim_start_matches('?')
                .split('&')
                .find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == name))
                .and_then(|(_, v)| v.parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        Self {
            auto: get("auto") > 0.0,
            stall: get("stall"),
            bevy_audio: get("bevy_audio") > 0.0,
            speed: get("speed") as f32,
        }
    }
}

#[derive(Resource)]
struct Sounds {
    boom: Handle<Clip>,
    hit: Handle<Clip>,
    chime: Handle<Clip>,
    splash: Handle<Clip>,
}

#[derive(Resource, Default)]
struct Picked(usize);

#[derive(Component)]
struct Label;

/// The fire in the corner.
const FIRE: Vec3 = Vec3::new(-3.2, 0.15, -1.5);

fn main() {
    App::new()
        .add_plugins((
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        title: "Popfx and worklet audio".into(),
                        canvas: Some("#game".into()),
                        fit_canvas_to_parent: true,
                        ..default()
                    }),
                    ..default()
                })
                .set(AssetPlugin {
                    meta_check: bevy::asset::AssetMetaCheck::Never,
                    ..default()
                }),
            PopFxPlugin::default(),
            WorkletAudioPlugin,
        ))
        .insert_resource(ClearColor(Color::srgb(0.06, 0.07, 0.1)))
        .insert_resource(Opts::read())
        .init_resource::<Picked>()
        .add_systems(Startup, setup)
        .add_systems(Update, (pick, throw, burn, label, stall))
        .run();
}

fn setup(
    mut commands: Commands,
    assets: Res<AssetServer>,
    opts: Res<Opts>,
    mut time: ResMut<Time<Virtual>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if opts.speed > 0.0 {
        time.set_relative_speed(opts.speed);
    }
    commands.insert_resource(Sounds {
        boom: assets.load("boom.wav"),
        hit: assets.load("hit.wav"),
        chime: assets.load("chime.wav"),
        splash: assets.load("splash.wav"),
    });
    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(0.0, 2.6, 6.5).looking_at(Vec3::new(0.0, 0.8, 0.0), Vec3::Y),
        Ear,
    ));
    commands.spawn((
        DirectionalLight {
            illuminance: 5_000.0,
            ..default()
        },
        Transform::from_xyz(4.0, 8.0, 5.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(40.0, 40.0))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.24, 0.27, 0.3),
            perceptual_roughness: 0.95,
            ..default()
        })),
    ));
    let cube = meshes.add(Cuboid::from_length(1.0));
    let paint = materials.add(Color::srgb(0.55, 0.42, 0.3));
    for (x, z, s) in [(2.8, -1.8, 1.2), (3.6, -0.4, 0.8), (-1.6, -3.5, 1.6)] {
        commands.spawn((
            Mesh3d(cube.clone()),
            MeshMaterial3d(paint.clone()),
            Transform::from_xyz(x, s / 2.0, z).with_scale(Vec3::splat(s)),
        ));
    }
    if opts.bevy_audio {
        commands.spawn((
            AudioPlayer::new(assets.load("hum.wav")),
            PlaybackSettings::LOOP,
        ));
    } else {
        commands.spawn((
            Transform::from_translation(FIRE),
            LoopingSound::new(
                assets.load("hum.wav"),
                Sound::default().volume(0.15).range(8.0, 60.0),
            ),
        ));
    }
    commands.spawn((
        Label,
        Text::default(),
        Node {
            position_type: PositionType::Absolute,
            left: px(16),
            bottom: px(14),
            ..default()
        },
    ));
}

const KEYS: [KeyCode; 12] = [
    KeyCode::Digit1,
    KeyCode::Digit2,
    KeyCode::Digit3,
    KeyCode::Digit4,
    KeyCode::Digit5,
    KeyCode::Digit6,
    KeyCode::Digit7,
    KeyCode::Digit8,
    KeyCode::Digit9,
    KeyCode::Digit0,
    KeyCode::Minus,
    KeyCode::Equal,
];

fn pick(keys: Res<ButtonInput<KeyCode>>, mut picked: ResMut<Picked>) {
    if let Some(i) = KEYS.iter().position(|k| keys.just_pressed(*k)) {
        picked.0 = i;
    }
    if keys.just_pressed(KeyCode::Space) {
        picked.0 = (picked.0 + 1) % Pop::ALL.len();
    }
}

fn throw(
    time: Res<Time>,
    opts: Res<Opts>,
    mouse: Res<ButtonInput<MouseButton>>,
    window: Single<&Window, With<PrimaryWindow>>,
    cam: Single<(&Camera, &GlobalTransform)>,
    sounds: Res<Sounds>,
    (mut fx, mut audio, mut picked): (ResMut<PopFx>, ResMut<Audio>, ResMut<Picked>),
    mut next: Local<f32>,
) {
    let at = if opts.auto {
        if time.elapsed_secs() < *next {
            return;
        }
        *next = time.elapsed_secs() + 0.8;
        picked.0 = (picked.0 + 1) % Pop::ALL.len();
        Vec3::new(0.0, 0.3, 0.5)
    } else {
        if !mouse.just_pressed(MouseButton::Left) {
            return;
        }
        let Some(ray) = window
            .cursor_position()
            .and_then(|c| cam.0.viewport_to_world(cam.1, c).ok())
        else {
            return;
        };
        let Some(t) = ray.intersect_plane(Vec3::ZERO, InfinitePlane3d::new(Vec3::Y)) else {
            return;
        };
        ray.get_point(t.min(25.0)) + Vec3::Y * 0.1
    };
    let what = Pop::ALL[picked.0];
    let tint = match what {
        Pop::Pickup => Color::srgb(1.0, 0.8, 0.25),
        Pop::Magic => Color::srgb(0.45, 0.4, 1.0),
        _ => Color::srgb(0.66, 0.6, 0.5),
    };
    // A big sprite at floor level is cut off where it meets the floor.
    let at = match what {
        Pop::Pickup | Pop::Magic | Pop::Explosion | Pop::Smoke => at + Vec3::Y * 1.1,
        _ => at,
    };
    // Life-size is right for a first-person game; this camera stands back.
    fx.throw(what, Throw::at(at).tinted(tint).scaled(2.0));
    let (clip, volume) = match what {
        Pop::Explosion => (&sounds.boom, 1.0),
        Pop::Plume => (&sounds.boom, 0.4),
        Pop::Splash | Pop::Blood | Pop::Leaves | Pop::Smoke | Pop::Fire => (&sounds.splash, 0.5),
        Pop::Pickup | Pop::Magic => (&sounds.chime, 0.5),
        _ => (&sounds.hit, 0.6),
    };
    let pitch = 0.92 + 0.16 * (time.elapsed_secs() * 7.3).fract();
    audio.play(
        clip,
        Sound::at(at).volume(volume).pitch(pitch).range(7.0, 60.0),
    );
}

/// A flame that burns: a lick of fire and a wisp of smoke, over and over.
fn burn(time: Res<Time>, mut fx: ResMut<PopFx>, mut due: Local<(f32, f32)>) {
    let now = time.elapsed_secs();
    if now > due.0 {
        due.0 = now + 0.04;
        fx.throw(Pop::Fire, Throw::at(FIRE).scaled(2.0));
    }
    if now > due.1 {
        due.1 = now + 0.5;
        fx.throw(Pop::Smoke, Throw::at(FIRE + Vec3::Y * 0.7).scaled(0.6));
    }
}

fn label(
    picked: Res<Picked>,
    fx: Res<PopFx>,
    audio: Res<Audio>,
    mut text: Single<&mut Text, With<Label>>,
) {
    let say = format!(
        "{:?}   click the ground to throw it, space for the next\n{} particles in 2 draw calls, sound {}",
        Pop::ALL[picked.0],
        fx.live(),
        if audio.running() { "on" } else { "starts on your first click" },
    );
    if text.0 != say {
        text.0 = say;
    }
}

/// Make the frame late, as a level loading or a big spawn does.
fn stall(opts: Res<Opts>) {
    #[cfg(target_arch = "wasm32")]
    if opts.stall > 0.0 {
        if let Some(p) = web_sys::window().and_then(|w| w.performance()) {
            let end = p.now() + opts.stall;
            while p.now() < end {}
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if opts.stall > 0.0 {
        std::thread::sleep(std::time::Duration::from_secs_f64(opts.stall / 1000.0));
    }
}
