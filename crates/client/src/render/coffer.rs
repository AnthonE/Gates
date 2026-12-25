//! The black coffer on the ziggurat's summit (`sim_core::beacon`), drawn: a
//! chest that stands there all wipe, a seam of blue light under its lid while
//! it counts, the lid up while what it opened into lies in it.
//!
//! It has no body in the sim (nothing collides with it), and the bag it opens
//! into is not drawn (`structures::stream`): the coffer is the crate.

use bevy::light::NotShadowCaster;
use bevy::prelude::*;
use sim_core::beacon::{BEACON_COFFER, COFFER_SPOT};
use sim_core::limits::TICK_HZ;

use super::props::{boxes_mesh_with, linear};
use super::{Eye, Net, WorldEntity, WorldId};
use crate::sound::mixer::Request;
use crate::sound::Cue;
use crate::ui::beacon::{self as words, Stage};

const BLACK: u32 = 0x15161a;
const EDGE: u32 = 0x2b2d33;
/// How tall its body stands, and where the lid turns: along its back edge.
const BODY_H: f32 = 0.72;
const HINGE_Z: f32 = -0.42;
/// How far the lid stands open, radians, and the share of that left to go
/// after a second of moving.
const LID_UP: f32 = 1.15;
const LID_EASE: f32 = 0.06;
/// The seam's blue, and how far over white it burns at full.
const SEAM: [f32; 3] = [0.16, 0.42, 1.0];
const SEAM_GAIN: f32 = 9.0;
const SEAM_LUMENS: f32 = 90_000.0;
/// Seconds a pulse of the seam takes, and in the last minute.
const PULSE_S: f64 = 4.0;
const PULSE_LAST_S: f64 = 1.0;
/// Its tick is asked for inside this (the cue carries 70 m).
const PIP_M: f32 = 90.0;

/// What is drawn of it, once this island's is placed.
#[derive(Resource)]
pub struct CofferArt {
    body: Handle<Mesh>,
    lid: Handle<Mesh>,
    seam: Handle<Mesh>,
    paint: Handle<StandardMaterial>,
    glow: Handle<StandardMaterial>,
    placed: Option<Placed>,
}

struct Placed {
    root: Entity,
    lid: Entity,
    seam: Entity,
    light: Entity,
    at: Vec3,
    /// How far the lid is up, `0..=1`.
    up: f32,
    lit: f32,
    /// The last whole second of the count ticked aloud.
    pip: u32,
}

pub fn load(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    // A stepped foot, the chest, and its corners in a paler iron.
    let mut body = vec![
        ([0.0, 0.06, 0.0], [0.92, 0.06, 0.56], EDGE),
        ([0.0, 0.42, 0.0], [0.78, 0.30, 0.42], BLACK),
    ];
    let mut lid = vec![([0.0, 0.11, 0.42], [0.82, 0.09, 0.46], BLACK)];
    for x in [-0.7f32, 0.0, 0.7] {
        body.push(([x, 0.42, 0.0], [0.05, 0.29, 0.45], EDGE));
        lid.push(([x, 0.115, 0.42], [0.05, 0.105, 0.49], EDGE));
    }
    commands.insert_resource(CofferArt {
        body: meshes.add(boxes_mesh_with(&body, linear, 1.0)),
        lid: meshes.add(boxes_mesh_with(&lid, linear, 1.0)),
        seam: meshes.add(Cuboid::new(1.58, 0.035, 0.86)),
        paint: materials.add(StandardMaterial {
            perceptual_roughness: 0.42,
            metallic: 0.25,
            ..default()
        }),
        glow: materials.add(StandardMaterial {
            base_color: Color::BLACK,
            unlit: true,
            ..default()
        }),
        placed: None,
    });
}

fn place(commands: &mut Commands, a: &CofferArt, at: Vec3, turn: Quat) -> Placed {
    let seam = commands
        .spawn((
            Mesh3d(a.seam.clone()),
            MeshMaterial3d(a.glow.clone()),
            Transform::from_xyz(0.0, BODY_H + 0.01, 0.0),
            NotShadowCaster,
            Visibility::Hidden,
        ))
        .id();
    let light = commands
        .spawn((
            PointLight {
                color: Color::srgb(SEAM[0], SEAM[1], SEAM[2]),
                intensity: 0.0,
                range: 16.0,
                shadows_enabled: false,
                ..default()
            },
            Transform::from_xyz(0.0, 1.5, 0.5),
        ))
        .id();
    let lid = commands
        .spawn((
            Mesh3d(a.lid.clone()),
            MeshMaterial3d(a.paint.clone()),
            Transform::from_xyz(0.0, BODY_H, HINGE_Z),
        ))
        .id();
    let root = commands
        .spawn((
            WorldEntity,
            Mesh3d(a.body.clone()),
            MeshMaterial3d(a.paint.clone()),
            Transform::from_translation(at).with_rotation(turn),
        ))
        .add_children(&[seam, light, lid])
        .id();
    Placed {
        root,
        lid,
        seam,
        light,
        at,
        up: 0.0,
        lit: 0.0,
        pip: 0,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn stream(
    mut commands: Commands,
    art: Option<ResMut<CofferArt>>,
    world: Option<Res<WorldId>>,
    net: NonSend<Net>,
    eye: Res<Eye>,
    time: Res<Time>,
    gain: Res<super::rig::FlameGain>,
    mut sound: ResMut<super::audio::Sound>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut parts: Query<(&mut Transform, &mut Visibility), Without<PointLight>>,
    mut lights: Query<&mut PointLight>,
) {
    let (Some(mut art), Some(world)) = (art, world) else {
        return; // Startup has not run yet.
    };
    let lost = |p: &Placed| commands.get_entity(p.root).is_err();
    if art.placed.as_ref().is_none_or(lost) {
        // None on this island, or placed next frame once it can be reached.
        let z = &world.haven.ziggurat;
        art.placed = sim_core::spot::world(&world.haven, &COFFER_SPOT).map(|(x, y, wz)| {
            // Its front is to the middle of the summit.
            let turn = Quat::from_rotation_y((z.x - x).atan2(z.z - wz));
            place(&mut commands, &art, Vec3::new(x, y, wz), turn)
        });
        return;
    }
    let CofferArt { glow, placed, .. } = &mut *art;
    let Some(p) = placed.as_mut() else {
        return;
    };
    let core = &net.session.core;
    let tick = core.server_tick_est();
    let mark = core.beacons[BEACON_COFFER].as_ref();
    let stage = mark.map(|b| words::stage(BEACON_COFFER, b, tick));

    let up = if stage == Some(Stage::Open) { 1.0 } else { 0.0 };
    if p.up != up {
        let k = 1.0 - LID_EASE.powf(time.delta_secs());
        p.up += (up - p.up) * k;
        if (up - p.up).abs() < 0.002 {
            p.up = up;
        }
        if let Ok((mut t, _)) = parts.get_mut(p.lid) {
            t.rotation = Quat::from_rotation_x(-LID_UP * p.up);
        }
    }

    // The seam: slow while there is time, a beat a second in the last minute,
    // steady once it is open.
    let left = mark.map_or(0, |b| words::lock_left(b, tick));
    let lit = match stage {
        None => 0.0,
        Some(Stage::Open) => 0.7,
        Some(_) => {
            let s = if left > 60 { PULSE_S } else { PULSE_LAST_S };
            let beat = (tick / TICK_HZ as f64 / s).rem_euclid(1.0) as f32;
            0.25 + 0.75 * (0.5 - 0.5 * (beat * std::f32::consts::TAU).cos())
        }
    };
    if p.lit != lit {
        p.lit = lit;
        if let Some(m) = materials.get_mut(&*glow) {
            let [r, g, b] = SEAM.map(|c| c * SEAM_GAIN * lit);
            m.base_color = Color::linear_rgb(r, g, b);
        }
        if let Ok((_, mut vis)) = parts.get_mut(p.seam) {
            vis.set_if_neq(if lit > 0.0 {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            });
        }
    }
    if let Ok(mut light) = lights.get_mut(p.light) {
        let want = SEAM_LUMENS * lit * gain.0;
        if light.intensity != want {
            light.intensity = want;
        }
    }

    // Its tick: every five seconds, then every one in the last minute.
    if stage == Some(Stage::Locked) && left != p.pip {
        p.pip = left;
        if (left <= 60 || left.is_multiple_of(5)) && p.at.distance(eye.pos) < PIP_M {
            sound.play(Request::at(
                Cue::SentryLock,
                (p.at + Vec3::Y * BODY_H).to_array(),
            ));
        }
    }
}
