//! The island's announced things, drawn (`sim_core::beacon`): the supply
//! plane, its crate coming down under a canopy, and the light and the smoke
//! that say where it lies.
//!
//! Everything here is a closed form of the wire's one record and the server
//! tick (`beacon::plane_at`, `beacon::crate_y`), so a client that joins
//! mid-fall draws the same flight as one that watched it start. Nothing is
//! decided here.
//!
//! **The crate has one owner at a time**: this file until the opened bag
//! (`BAG_KIND_CRATE`) is in the client's set, `structures::stream` from
//! then. Both draw [`CRATE_GLB`] turned by [`crate_facing`], so the handover
//! shows nothing.

use bevy::light::NotShadowCaster;
use bevy::prelude::*;
use client_core::core::ClientCore;
use protocol::WireBeacon;
use sim_core::beacon::{by_air, crate_y, lands_at, plane_at, BEACON_SIGNAL};
use sim_core::limits::{MAX_BEACONS, TICK_HZ};
use sim_core::movement::POS_XZ_Q;
use std::f32::consts::TAU;

use super::fx::atlas;
use super::fx::pool::Particle;
use super::fx::table::{emit, Layer};
use super::fx::Fx;
use super::impact::Matter;
use super::props::{linear, Soup};
use super::rig::EyeCam;
use super::{ui, Eye, Net, WorldEntity, WorldId};
use crate::sound::mixer::Request;
use crate::sound::Cue;
use crate::ui::beacon::{self as words, Stage};

/// The crate: the elite room's, in steel and gold.
pub const CRATE_GLB: &str = "models/prop/crate_elite.glb";
/// Its model is centred; half its height lifts it onto the ground.
pub const CRATE_HALF_H: f32 = 0.38;

/// The canopy: half as wide as this, its hem this far over the crate.
const CANOPY_R: f32 = 3.6;
const CANOPY_UP: f32 = 6.2;
/// Seconds it takes to fill, and to settle beside the crate once down.
const FILL_S: f32 = 2.2;
const SETTLE_S: f32 = 3.5;
/// How far off the crate it comes to lie.
const SPILL_M: f32 = 4.2;

/// The plane's dull greys: its skin, its darker belly and its engines.
const SKIN: u32 = 0x7c8083;
const DARK: u32 = 0x4a4d50;
/// The wingtip strobes and the tail light, in the plane's frame.
const STROBES: [Vec3; 2] = [Vec3::new(17.6, 2.3, 1.0), Vec3::new(-17.6, 2.3, 1.0)];
const TAIL_LIGHT: Vec3 = Vec3::new(0.0, 7.0, -13.2);
/// A light's radius, metres, and how much of its distance it is drawn at
/// least: a dot that stays a dot on the far side of the island.
const LAMP_R: f32 = 0.3;
const LAMP_PER_M: f32 = 0.0022;

/// The crate's light, and how near the camera its real light is worth
/// having.
const LIGHT_UP: f32 = 0.95;
const LIGHT_LUMENS: f32 = 60_000.0;
const SHUT: Color = Color::srgb(1.0, 0.08, 0.05);
const OPEN: Color = Color::srgb(0.15, 1.0, 0.3);

/// The smoke column: puffs a second while it lies shut and once it is open,
/// how long one lasts, and how fast it climbs, so it stands some 85 m,
/// over any treetop.
const PUFFS_SHUT: f32 = 4.4;
const PUFFS_OPEN: f32 = 1.6;
const PUFF_S: f32 = 17.0;
const PUFF_RISE: f32 = 5.0;
/// From this far off the column is drawn larger with distance, to this many
/// times over: it is a sign first, and at its own size a kilometre of haze
/// leaves nothing of it.
const SMOKE_GROWS_M: f32 = 300.0;
const SMOKE_GROWS_MAX: f32 = 3.0;
/// Past this the column is a hair on the haze and is not thrown.
const SMOKE_FAR_M: f32 = 2_200.0;

/// A crate's own smoke, dark: it is looked for against the sky, and pale
/// smoke is a cloud there. And a signal's, until what it called is down.
pub(super) const GREY: Vec3 = Vec3::new(1.0, 1.0, 1.02);
const PURPLE: Vec3 = Vec3::new(2.0, 0.45, 4.2);

/// The words over the crate are shown inside this.
const WORDS_M: f32 = 60.0;
/// The lock's tick is asked for inside this (its cue carries 70 m).
const PIP_M: f32 = 90.0;

/// How a crate at (`qx`, `qz`) is turned: the wire carries no facing, and the
/// bag it opens into stands where it did.
pub fn crate_facing(qx: i32, qz: i32) -> Quat {
    let h = (qx as u32).wrapping_mul(2_654_435_761) ^ (qz as u32).wrapping_mul(0x9E37_79B1);
    Quat::from_rotation_y((h >> 24) as f32 / 256.0 * TAU)
}

/// Where the nearest supply plane is and how it is heading, for its sound.
pub fn plane_near(core: &ClientCore, eye: Vec3) -> Option<Vec3> {
    let tick = core.server_tick_est();
    core.beacons
        .iter()
        .enumerate()
        .filter_map(|(i, b)| plane_at(i, &b.as_ref()?.beacon(), tick))
        .map(|(x, y, z)| Vec3::new(x, y, z))
        .min_by(|a, b| a.distance_squared(eye).total_cmp(&b.distance_squared(eye)))
}

#[derive(Resource)]
pub struct BeaconAssets {
    plane: Handle<Mesh>,
    crate_mesh: Handle<Mesh>,
    crate_mat: Handle<StandardMaterial>,
    canopy: Handle<Mesh>,
    cords: Handle<Mesh>,
    lamp: Handle<Mesh>,
    paint: Handle<StandardMaterial>,
    cloth: Handle<StandardMaterial>,
    white: Handle<StandardMaterial>,
    red: Handle<StandardMaterial>,
    green: Handle<StandardMaterial>,
}

/// One slot as drawn.
struct Live {
    /// The record's own tick: a new one is a new thing.
    at: u32,
    plane: Entity,
    lamps: [Entity; 3],
    /// The crate's root, at its feet; under it the model, the canopy, the
    /// cords and the light.
    root: Entity,
    model: Entity,
    canopy: Entity,
    cords: Entity,
    light: Entity,
    /// The drawn ground under it, and its slope there.
    ground: f32,
    up: Vec3,
    /// The opened bag has been seen: `structures` draws the crate now.
    handed: bool,
    was_down: bool,
    /// The last whole second of the lock ticked aloud.
    pip: u32,
    /// Smoke owed, in puffs, and the rolls behind them.
    owed: f32,
    puffs: u32,
}

#[derive(Resource, Default)]
pub struct Drawn {
    slots: [Option<Live>; MAX_BEACONS],
}

/// An opened crate's bag as `structures` draws it.
#[derive(Component)]
pub struct Opened(pub protocol::WireBag);

/// Hide the crate of a bag that lies in the coffer or in a fallen star: they
/// stand there already (`coffer.rs`, `star.rs`). Asked each frame, because a
/// joiner can hear of the bag before the mark over it.
pub fn within(net: NonSend<Net>, mut crates: Query<(&Opened, &mut Visibility)>) {
    for (o, mut vis) in &mut crates {
        let own = by_air(words::slot_of(&net.session.core.beacons, &o.0));
        vis.set_if_neq(if own {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
}

/// The words over slot `0`'s crate.
#[derive(Component)]
pub struct CrateWords(usize);

/// A body of rings along +Z: `(z, y, half-width, half-height)`, skinned round
/// with `n` sides.
fn hull(s: &mut Soup, x: f32, rings: &[(f32, f32, f32, f32)], n: usize, top: u32, under: u32) {
    let at = |r: (f32, f32, f32, f32), i: usize| {
        let a = i as f32 / n as f32 * TAU;
        Vec3::new(x + r.2 * a.cos(), r.1 + r.3 * a.sin(), r.0)
    };
    for w in rings.windows(2) {
        let mid = Vec3::new(x, (w[0].1 + w[1].1) * 0.5, (w[0].0 + w[1].0) * 0.5);
        for i in 0..n {
            let (a, b) = (at(w[0], i), at(w[0], i + 1));
            let (c, d) = (at(w[1], i), at(w[1], i + 1));
            let low = (i as f32 + 0.5) / n as f32 > 0.5;
            let [r, g, b2] = linear(if low { under } else { top });
            let ink = move |_: Vec3| [r, g, b2, 1.0];
            s.tri(a, b, d, ink, Some(mid), 0.7);
            s.tri(a, d, c, ink, Some(mid), 0.7);
        }
    }
}

/// A flat plate between a root and a tip chord, each `(at, front, back,
/// half-thickness)` with `front` and `back` along +Z from `at`; thick along
/// `up`.
fn plate(
    s: &mut Soup,
    root: (Vec3, f32, f32, f32),
    tip: (Vec3, f32, f32, f32),
    up: Vec3,
    hex: u32,
) {
    let corner = |(at, f, b, h): (Vec3, f32, f32, f32), front: bool, over: bool| {
        at + Vec3::Z * if front { f } else { b } + up * if over { h } else { -h }
    };
    let [r, g, b] = linear(hex);
    let mid = (root.0 + tip.0) * 0.5 + Vec3::Z * (root.1 + root.2 + tip.1 + tip.2) * 0.25;
    let mut quad = |q: [Vec3; 4], shade: f32| {
        // Wound to face away from the plate's middle, whichever side it is on.
        let n = (q[1] - q[0]).cross(q[2] - q[0]);
        let q = if n.dot((q[0] + q[2]) * 0.5 - mid) < 0.0 {
            [q[3], q[2], q[1], q[0]]
        } else {
            q
        };
        let ink = move |_: Vec3| [r * shade, g * shade, b * shade, 1.0];
        s.tri(q[0], q[1], q[2], ink, None, 0.0);
        s.tri(q[0], q[2], q[3], ink, None, 0.0);
    };
    for over in [true, false] {
        quad(
            [
                corner(root, true, over),
                corner(tip, true, over),
                corner(tip, false, over),
                corner(root, false, over),
            ],
            if over { 1.0 } else { 0.8 },
        );
    }
    for front in [true, false] {
        quad(
            [
                corner(root, front, true),
                corner(tip, front, true),
                corner(tip, front, false),
                corner(root, front, false),
            ],
            0.9,
        );
    }
    quad(
        [
            corner(tip, true, true),
            corner(tip, false, true),
            corner(tip, false, false),
            corner(tip, true, false),
        ],
        0.9,
    );
}

/// A high-winged four-engined freighter, 28 m long and 36 m across, nose
/// down +Z, its middle at the origin. No markings.
fn plane_mesh() -> Mesh {
    let mut s = Soup::tiling(1.0);
    hull(
        &mut s,
        0.0,
        &[
            (14.0, -0.5, 0.05, 0.05),
            (13.2, -0.4, 1.0, 0.95),
            (11.4, -0.1, 1.75, 1.75),
            (9.0, 0.0, 2.05, 2.15),
            (-3.5, 0.0, 2.05, 2.15),
            (-8.0, 0.8, 1.6, 1.5),
            (-12.6, 1.8, 0.75, 0.7),
            (-14.0, 2.1, 0.1, 0.15),
        ],
        16,
        SKIN,
        DARK,
    );
    for side in [1.0f32, -1.0] {
        let at = |x: f32, y: f32| Vec3::new(x * side, y, 0.0);
        plate(
            &mut s,
            (at(0.0, 2.15), 3.4, -1.6, 0.32),
            (at(17.8, 2.35), 1.9, 0.1, 0.12),
            Vec3::Y,
            SKIN,
        );
        plate(
            &mut s,
            (at(0.0, 2.3), -10.4, -13.4, 0.16),
            (at(6.4, 2.4), -11.8, -13.5, 0.07),
            Vec3::Y,
            SKIN,
        );
        for x in [5.2f32, 10.4] {
            hull(
                &mut s,
                x * side,
                &[
                    (5.0, 1.75, 0.1, 0.1),
                    (4.7, 1.75, 0.5, 0.5),
                    (3.2, 1.75, 0.62, 0.7),
                    (0.0, 1.9, 0.4, 0.45),
                    (-1.2, 2.0, 0.05, 0.1),
                ],
                10,
                DARK,
                DARK,
            );
            // The propeller, a blur: two crossed blades' worth of dark plate.
            for turn in [Vec3::X, Vec3::Y] {
                let hub = at(x, 1.75) + Vec3::Z * 4.85;
                let side_of = turn.cross(Vec3::Z);
                plate(
                    &mut s,
                    (hub - turn * 1.9, 0.02, -0.02, 0.13),
                    (hub + turn * 1.9, 0.02, -0.02, 0.13),
                    side_of,
                    DARK,
                );
            }
        }
    }
    // The fin.
    plate(
        &mut s,
        (Vec3::new(0.0, 1.8, 0.0), -8.6, -13.4, 0.18),
        (Vec3::new(0.0, 7.0, 0.0), -11.6, -13.8, 0.08),
        Vec3::X,
        SKIN,
    );
    s.mesh()
}

/// A round canopy of sixteen gores, white and a sun-faded orange by turns,
/// its hem at y = 0 and drawn in between the cords.
fn canopy_mesh() -> Mesh {
    const GORES: usize = 16;
    const RINGS: usize = 6;
    let mut s = Soup::tiling(1.0);
    let at = |g: usize, half: bool, r: usize| {
        let a = (g as f32 + if half { 0.5 } else { 0.0 }) / GORES as f32 * TAU;
        let t = r as f32 / RINGS as f32;
        let (y, wide) = ((t * TAU * 0.25).cos(), (t * TAU * 0.25).sin());
        // The middle of a gore bellies out past its two cords, and up at the
        // hem.
        let belly = if half { 1.0 + 0.05 * t } else { 1.0 };
        let hem = if half { 0.35 * t * t * t } else { 0.0 };
        Vec3::new(
            a.cos() * wide * CANOPY_R * belly,
            y * CANOPY_R * 0.62 + hem,
            a.sin() * wide * CANOPY_R * belly,
        )
    };
    for g in 0..GORES {
        let [r, gr, b] = linear(if g % 2 == 0 { 0xcfcabd } else { 0xb5694a });
        let ink = move |_: Vec3| [r, gr, b, 1.0];
        for ring in 0..RINGS {
            for (e0, e1) in [((g, false), (g, true)), ((g, true), (g + 1, false))] {
                let (a, b) = (at(e0.0, e0.1, ring), at(e1.0, e1.1, ring));
                let (c, d) = (at(e0.0, e0.1, ring + 1), at(e1.0, e1.1, ring + 1));
                s.tri(a, b, d, ink, Some(Vec3::ZERO), 0.8);
                s.tri(a, d, c, ink, Some(Vec3::ZERO), 0.8);
            }
        }
    }
    s.mesh()
}

/// Eight cords from the hem (y = 0) down to the crate's top.
fn cords_mesh() -> Mesh {
    let mut s = Soup::tiling(1.0);
    let ink = |_: Vec3| [0.12, 0.12, 0.11, 1.0];
    for i in 0..8 {
        let a = i as f32 / 8.0 * TAU;
        let hem = Vec3::new(a.cos() * CANOPY_R, 0.0, a.sin() * CANOPY_R);
        let end = Vec3::new(
            a.cos() * 0.4,
            -CANOPY_UP + CRATE_HALF_H * 2.0,
            a.sin() * 0.3,
        );
        for w in [Vec3::X * 0.025, Vec3::Z * 0.025] {
            s.tri(hem - w, hem + w, end + w, ink, None, 0.0);
            s.tri(hem - w, end + w, end - w, ink, None, 0.0);
        }
    }
    s.mesh()
}

pub fn load(
    mut commands: Commands,
    server: Res<AssetServer>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let (crate_mesh, crate_mat) = super::mobs::model(&server, CRATE_GLB);
    // The lamps burn through the haze: they are what is seen of a plane two
    // kilometres off.
    let mut lamp = |c: [f32; 3]| {
        materials.add(StandardMaterial {
            base_color: Color::linear_rgb(c[0], c[1], c[2]),
            unlit: true,
            fog_enabled: false,
            ..default()
        })
    };
    let (white, red, green) = (
        lamp([14.0, 14.0, 16.0]),
        lamp([14.0, 0.7, 0.4]),
        lamp([0.8, 12.0, 2.0]),
    );
    commands.insert_resource(BeaconAssets {
        plane: meshes.add(plane_mesh()),
        crate_mesh,
        crate_mat,
        canopy: meshes.add(canopy_mesh()),
        cords: meshes.add(cords_mesh()),
        lamp: meshes.add(Sphere::new(1.0).mesh().ico(1).expect("a small sphere")),
        paint: materials.add(StandardMaterial {
            perceptual_roughness: 0.55,
            metallic: 0.3,
            ..default()
        }),
        cloth: materials.add(StandardMaterial {
            perceptual_roughness: 0.95,
            double_sided: true,
            cull_mode: None,
            ..default()
        }),
        white,
        red,
        green,
    });
    commands.init_resource::<Drawn>();
}

/// The words over a crate, one node a slot.
pub fn setup_words(mut commands: Commands) {
    for i in 0..MAX_BEACONS {
        commands.spawn((
            WorldEntity,
            CrateWords(i),
            Node {
                position_type: PositionType::Absolute,
                // Centred by eye: the line is one length for its whole life.
                margin: UiRect {
                    left: Val::Px(-40.0),
                    top: Val::Px(-10.0),
                    ..default()
                },
                ..default()
            },
            Text::new(""),
            ui::font_bold(15.0),
            TextColor(Color::srgba(0.95, 0.93, 0.88, 0.95)),
            ui::TEXT_SHADOW,
            Visibility::Hidden,
            Pickable::IGNORE,
        ));
    }
}

fn spawn(commands: &mut Commands, a: &BeaconAssets, b: &WireBeacon, world: &WorldId) -> Live {
    let rec = b.beacon();
    let (x, y, z) = rec.pos();
    let ground =
        |dx: f32, dz: f32| super::loot::surface_y(world.seed, &world.haven, x + dx, z + dz);
    // On open ground, the ground as drawn; on anything else, the sim's word.
    let open_ground = (sim_core::terrain::ground(world.seed, &world.haven, x, z) - y).abs() < 0.1;
    let (floor, up) = if open_ground {
        let slope = Vec3::new(
            (ground(-1.5, 0.0) - ground(1.5, 0.0)) / 3.0,
            1.0,
            (ground(0.0, -1.5) - ground(0.0, 1.5)) / 3.0,
        );
        (ground(0.0, 0.0), slope.normalize())
    } else {
        (y, Vec3::Y)
    };
    let mut lamp = |mat: &Handle<StandardMaterial>, at: Vec3| {
        commands
            .spawn((
                Mesh3d(a.lamp.clone()),
                MeshMaterial3d(mat.clone()),
                Transform::from_translation(at),
                Visibility::Hidden,
                NotShadowCaster,
            ))
            .id()
    };
    let lamps = [
        lamp(&a.white, STROBES[0]),
        lamp(&a.white, STROBES[1]),
        lamp(&a.red, TAIL_LIGHT),
    ];
    let light = lamp(&a.red, Vec3::Y * LIGHT_UP);
    commands.entity(light).insert(PointLight {
        color: SHUT,
        intensity: 0.0,
        range: 14.0,
        shadows_enabled: false,
        ..default()
    });
    let plane = commands
        .spawn((
            WorldEntity,
            Mesh3d(a.plane.clone()),
            MeshMaterial3d(a.paint.clone()),
            Transform::default(),
            Visibility::Hidden,
            NotShadowCaster,
        ))
        .add_children(&lamps)
        .id();
    let mut part = |mesh: &Handle<Mesh>, mat: &Handle<StandardMaterial>, at: Transform| {
        commands
            .spawn((Mesh3d(mesh.clone()), MeshMaterial3d(mat.clone()), at))
            .id()
    };
    let model = part(
        &a.crate_mesh,
        &a.crate_mat,
        Transform::from_xyz(0.0, CRATE_HALF_H, 0.0).with_rotation(crate_facing(b.qx, b.qz)),
    );
    let canopy = part(
        &a.canopy,
        &a.cloth,
        Transform::from_xyz(0.0, CANOPY_UP, 0.0),
    );
    let cords = part(&a.cords, &a.cloth, Transform::from_xyz(0.0, CANOPY_UP, 0.0));
    let root = commands
        .spawn((WorldEntity, Transform::default(), Visibility::Hidden))
        .add_children(&[model, canopy, cords, light])
        .id();
    Live {
        at: b.at,
        plane,
        lamps,
        root,
        model,
        canopy,
        cords,
        light,
        ground: floor,
        up,
        handed: false,
        was_down: true,
        pip: 0,
        owed: 0.0,
        puffs: 0,
    }
}

/// A roll in `0..1` for puff `n`'s `k`th draw.
fn roll(n: u32, k: u32) -> f32 {
    (sim_core::rng::cell_hash(0, n as i32, k as i32, 2_210) >> 40) as f32 / (1u32 << 24) as f32
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn stream(
    mut commands: Commands,
    drawn: Option<ResMut<Drawn>>,
    assets: Option<Res<BeaconAssets>>,
    world: Option<Res<WorldId>>,
    net: NonSend<Net>,
    eye: Res<Eye>,
    time: Res<Time>,
    weather: Res<super::weather::WeatherNow>,
    gain: Res<super::rig::FlameGain>,
    mut fx: ResMut<Fx>,
    mut sound: ResMut<super::audio::Sound>,
    mut parts: Query<(&mut Transform, &mut Visibility)>,
    mut lights: Query<(&mut PointLight, &mut MeshMaterial3d<StandardMaterial>)>,
) {
    let (Some(mut drawn), Some(assets), Some(world)) = (drawn, assets, world) else {
        return; // Startup has not run yet.
    };
    let core = &net.session.core;
    let tick = core.server_tick_est();
    for (i, slot) in drawn.slots.iter_mut().enumerate() {
        // What no plane brings has its own file (`coffer.rs`, `star.rs`).
        let b = core.beacons[i].as_ref().filter(|_| by_air(i));
        // Gone, replaced, or its entities taken by a world teardown.
        let stale = slot.as_ref().is_some_and(|l| {
            b.is_none_or(|b| b.at != l.at) || commands.get_entity(l.root).is_err()
        });
        if stale {
            if let Some(l) = slot.take() {
                for e in [l.plane, l.root] {
                    if let Ok(mut e) = commands.get_entity(e) {
                        e.despawn();
                    }
                }
            }
        }
        let Some(b) = b else {
            continue;
        };
        let Some(l) = slot else {
            // Placed next frame, once its parts can be reached.
            *slot = Some(spawn(&mut commands, &assets, b, &world));
            continue;
        };
        let rec = b.beacon();
        let mut set = |e: Entity, tf: Option<Transform>, shown: bool| {
            if let Ok((mut t, mut vis)) = parts.get_mut(e) {
                if let Some(tf) = tf {
                    *t = tf;
                }
                vis.set_if_neq(if shown {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                });
            }
        };

        // The plane, and its lights: two quick flashes at the wingtips every
        // second and a quarter, a steady red on the tail.
        let (dx, dz) = sim_core::yaw_dir((b.yaw as u16) << 8);
        let plane = plane_at(i, &rec, tick).map(|(x, y, z)| Vec3::new(x, y, z));
        set(
            l.plane,
            plane.map(|p| {
                Transform::from_translation(p).with_rotation(Quat::from_rotation_y(dx.atan2(dz)))
            }),
            plane.is_some(),
        );
        if let Some(p) = plane {
            let r = LAMP_R.max(p.distance(eye.pos) * LAMP_PER_M);
            let beat = (tick / TICK_HZ as f64).rem_euclid(1.25);
            let flash = beat < 0.07 || (0.16..0.23).contains(&beat);
            for (k, (e, at)) in l
                .lamps
                .iter()
                .zip([STROBES[0], STROBES[1], TAIL_LIGHT])
                .enumerate()
            {
                let tf = Transform::from_translation(at).with_scale(Vec3::splat(r));
                set(*e, Some(tf), k == 2 || flash);
            }
        }

        // The crate and its canopy.
        let (x, _, z) = rec.pos();
        let stage = words::stage(i, b, tick);
        let feet = crate_y(&rec, tick).map(|y| Vec3::new(x, y.max(l.ground), z));
        let down = matches!(stage, Stage::Locked | Stage::Open);
        let feet = feet.map(|f| if down { f.with_y(l.ground) } else { f });
        let since_drop = ((tick - b.at as f64) / TICK_HZ as f64) as f32;
        let since_land = ((tick - lands_at(i, &rec) as f64) / TICK_HZ as f64) as f32;
        // It swings under the canopy, wider as it starts, turning slowly, and
        // steadies onto the facing it lies at in the last second and a half.
        let swing = if down {
            Quat::IDENTITY
        } else {
            let a = (0.07 + 0.12 * (-since_drop * 0.15).exp()) * (-since_land / 1.5).min(1.0);
            Quat::from_euler(
                EulerRot::XYZ,
                a * (since_drop * 1.15).sin(),
                0.05 * since_land,
                a * 0.8 * (since_drop * 0.93 + 1.0).cos(),
            )
        };
        // About the canopy, so the crate swings and the cloth leads it.
        let root = feet.map(|f| {
            let top = Vec3::Y * CANOPY_UP;
            Transform::from_translation(f + top - swing * top).with_rotation(swing)
        });
        set(l.root, root, root.is_some());

        let near_bag = |bag: &protocol::WireBag| {
            bag.is_crate()
                && ((bag.qx - b.qx) as f32 * POS_XZ_Q).abs() < 3.0
                && ((bag.qz - b.qz) as f32 * POS_XZ_Q).abs() < 3.0
        };
        l.handed |= b.open && core.bags.entries().iter().any(near_bag);
        set(l.model, None, !l.handed);
        // Filling, flying, then spilling down beside the crate.
        let fill = (since_drop / FILL_S).clamp(0.05, 1.0);
        let (cloth, cords) = if !down {
            let breathe = 1.0 + 0.03 * (since_drop * 2.3).sin();
            let wide = fill * breathe;
            let tf = Transform::from_xyz(0.0, CANOPY_UP, 0.0).with_scale(Vec3::new(
                wide,
                1.6 - 0.6 * fill,
                wide,
            ));
            (tf, true)
        } else {
            let k = (since_land / SETTLE_S).clamp(0.0, 1.0);
            let k = k * k * (3.0 - 2.0 * k);
            let side = crate_facing(b.qx, b.qz) * Vec3::X * SPILL_M;
            // Along the slope it lies on, a hand over it.
            let fall = Vec3::new(
                side.x,
                -(l.up.x * side.x + l.up.z * side.z) / l.up.y,
                side.z,
            );
            let at = Vec3::Y * CANOPY_UP * (1.0 - k) + fall * k + Vec3::Y * 0.12;
            let tf = Transform::from_translation(at)
                .with_rotation(Quat::IDENTITY.slerp(Quat::from_rotation_arc(Vec3::Y, l.up), k))
                .with_scale(Vec3::new(1.0 + 0.1 * k, 1.0 - 0.87 * k, 1.0 - 0.12 * k));
            (tf, k <= 0.0)
        };
        set(l.canopy, Some(cloth), true);
        set(l.cords, Some(cloth), cords);

        // Touching down: a thud and a skirt of dust, once, and only for
        // somebody who saw it in the air.
        let at = Vec3::new(x, l.ground, z);
        let dist = at.distance(eye.pos);
        if down && !l.was_down {
            sound.play(Request::at(Cue::Collapse, at.to_array()));
            if dist < 200.0 {
                emit(
                    &mut fx.soft,
                    Layer::Plume,
                    14,
                    at + Vec3::Y * 0.2,
                    Vec3::Y,
                    Matter::Stone,
                );
            }
        }
        l.was_down = down;

        // The lock's tick, a second at a time, and the light with it: red
        // and blinking while it is shut, a steady green once it is open.
        let left = words::lock_left(b, tick);
        if stage == Stage::Locked && left != l.pip {
            l.pip = left;
            if dist < PIP_M {
                sound.play(Request::at(Cue::SentryLock, [x, l.ground + 0.8, z]));
            }
        }
        let on = stage == Stage::Open || (tick / TICK_HZ as f64).rem_euclid(1.0) < 0.35;
        let r = 0.07f32.max(dist * LAMP_PER_M * 0.6);
        let bulb = Transform::from_xyz(0.0, LIGHT_UP, 0.0).with_scale(Vec3::splat(r));
        set(l.light, Some(bulb), on);
        if let Ok((mut light, mut mat)) = lights.get_mut(l.light) {
            let (color, bulb) = if stage == Stage::Open {
                (OPEN, &assets.green)
            } else {
                (SHUT, &assets.red)
            };
            if light.color != color {
                light.color = color;
                mat.0 = bulb.clone();
            }
            let want = if on { LIGHT_LUMENS * gain.0 } else { 0.0 };
            if light.intensity != want {
                light.intensity = want;
            }
        }

        // The smoke it stands under, leaning on the wind.
        // The can that called it burns until it is down.
        let burns = i == BEACON_SIGNAL && !down;
        if (down || burns) && dist < SMOKE_FAR_M {
            let rate = if stage == Stage::Open {
                PUFFS_OPEN
            } else {
                PUFFS_SHUT
            };
            l.owed = (l.owed + rate * time.delta_secs()).min(4.0);
            while l.owed >= 1.0 {
                l.owed -= 1.0;
                l.puffs = l.puffs.wrapping_add(1);
                let big = (dist / SMOKE_GROWS_M).clamp(1.0, SMOKE_GROWS_MAX);
                let (up, ink) = if burns { (0.2, PURPLE) } else { (0.6, GREY) };
                puff(&mut fx, l.puffs, at + Vec3::Y * up, &weather, big, ink);
            }
        }
    }
}

/// One puff of the column, `big` times its size, in `ink`.
pub(super) fn puff(
    fx: &mut Fx,
    n: u32,
    at: Vec3,
    weather: &super::weather::WeatherNow,
    big: f32,
    ink: Vec3,
) {
    let side = |k| roll(n, k) * 2.0 - 1.0;
    let lean = weather.wind_dir * (0.6 + 2.6 * weather.wind);
    let c = ink * (0.09 + 0.05 * roll(n, 4));
    let life = PUFF_S * (0.8 + 0.35 * roll(n, 0));
    fx.soft.spawn(Particle {
        left: life,
        life,
        pos: (at + Vec3::new(side(1) * 0.25, 0.0, side(2) * 0.25)).into(),
        vel: Vec3::new(
            lean.x + side(1) * 0.35,
            PUFF_RISE * big * (0.85 + 0.3 * roll(n, 3)),
            lean.y + side(2) * 0.35,
        )
        .into(),
        size0: big,
        size1: 10.0 * big,
        c0: [c.x, c.y, c.z, 0.95],
        c1: [c.x * 1.8, c.y * 1.8, c.z * 1.8, 0.0],
        roll: roll(n, 5) * TAU,
        spin: side(6) * 0.18,
        cell: atlas::SMOKE + (n % 2) as u8,
        seed: roll(n, 7),
        ..default()
    });
}

/// How near the top of the screen the countdown goes, per cent: over a crate at
/// your feet it stood in the compass and the banner under it.
const WORDS_TOP_PCT: f32 = 16.0;

/// The countdown over the crate, where the camera sees it.
pub fn crate_words(
    net: NonSend<Net>,
    eye: Res<Eye>,
    drawn: Option<Res<Drawn>>,
    cam: Query<(&Camera, &GlobalTransform), With<EyeCam>>,
    mut nodes: Query<(&CrateWords, &mut Node, &mut Text, &mut Visibility)>,
) {
    let core = &net.session.core;
    let tick = core.server_tick_est();
    let cam = cam.single().ok();
    for (w, mut node, mut text, mut vis) in &mut nodes {
        let place = core.beacons[w.0].as_ref().and_then(|b| {
            let (x, y, z) = b.beacon().pos();
            let l = drawn.as_ref()?.slots[w.0].as_ref();
            let at = Vec3::new(x, l.map_or(y, |l| l.ground) + 1.7, z);
            if core.dead
                || words::stage(w.0, b, tick) != Stage::Locked
                || at.distance(eye.pos) > WORDS_M
            {
                return None;
            }
            let (camera, xf) = cam?;
            let at = super::render_scale::on_screen(camera, xf, at)?;
            Some((at, words::status(w.0, b, tick)))
        });
        match place {
            Some((px, line)) => {
                if text.0 != line {
                    text.0 = line;
                }
                let y = px.y.max(WORDS_TOP_PCT);
                ui::place(&mut node, Val::Percent(px.x), Val::Percent(y));
                vis.set_if_neq(Visibility::Inherited);
            }
            None => {
                vis.set_if_neq(Visibility::Hidden);
            }
        }
    }
}
