//! A falling star and what it leaves (`sim_core::beacon`), drawn: a
//! green-white streak down the last seconds of its fall, a burst where it
//! lands, and a rock that glows and smokes until somebody empties it.
//!
//! The streak is a closed form of the wire's record and the server tick, so
//! everybody on the island sees one line. The bag in the rock is not drawn
//! (`beacons::within`): the rock is the crate.

use bevy::light::NotShadowCaster;
use bevy::prelude::*;
use sim_core::beacon::BEACON_STAR;
use sim_core::limits::TICK_HZ;

use super::fx::table::{emit, Layer};
use super::fx::Fx;
use super::impact::Matter;
use super::props::Soup;
use super::{Eye, Net, WorldEntity, WorldId};
use crate::sound::mixer::Request;
use crate::sound::Cue;

/// How long it is seen coming, from how high, and how far along the ground
/// it comes for each metre it falls: sixty degrees off the level.
const SEEN_S: f32 = 6.0;
const FROM_M: f32 = 900.0;
const LEAN: f32 = 0.577;
/// The trail behind it, and how wide it is at the head: never less than a
/// share of how far off it is, so the far side of the island sees it too.
const TRAIL_M: f32 = 420.0;
const HEAD_R: f32 = 1.1;
const HEAD_PER_M: f32 = 0.003;

const ROCK_GLB: &str = "models/prop/node_metal.glb";
/// Its share of an ore node's size, and how deep it went in.
const ROCK_K: f32 = 0.62;
const ROCK_UP: f32 = 0.2;
/// What still burns in it.
const HEAT: [f32; 3] = [0.30, 1.0, 0.55];
const HEAT_LUMENS: f32 = 9_000.0;
/// How bright the rock itself is with it. By its own texture, so it stays a
/// rock by day.
const GLOW: f32 = 0.16;
/// Its smoke, puffs a second: thin beside a crate's.
const PUFFS: f32 = 1.1;
const SMOKE_FAR_M: f32 = 1_200.0;

#[derive(Resource)]
pub struct StarArt {
    streak: Handle<Mesh>,
    light: Handle<StandardMaterial>,
    rock: Handle<Mesh>,
    stone: Handle<StandardMaterial>,
    /// [`Self::stone`] with the heat in it, once that has loaded.
    hot: Option<Handle<StandardMaterial>>,
    drawn: Option<Drawn>,
}

struct Drawn {
    /// The record's own tick: a new one is a new star.
    at: u32,
    streak: Entity,
    rock: Entity,
    glow: Entity,
    /// Where it lies, on the ground as drawn.
    lies: Vec3,
    was_up: bool,
    owed: f32,
    puffs: u32,
}

/// A tapering spike one metre long, its bright end at the origin and its tail
/// along +Y, fading out.
fn streak_mesh() -> Mesh {
    const SIDES: usize = 8;
    let mut s = Soup::tiling(1.0);
    let rim = |i: usize, y: f32, r: f32| {
        let a = i as f32 / SIDES as f32 * std::f32::consts::TAU;
        Vec3::new(a.cos() * r, y, a.sin() * r)
    };
    // White at the head, green down the tail, nothing by its end.
    let ink = |p: Vec3| {
        let k = (1.0 - p.y.max(0.0)).powi(2);
        let white = (1.0 - p.y.max(0.0) * 6.0).max(0.0);
        [(0.35 + 0.65 * white) * k, k, (0.55 + 0.45 * white) * k, 1.0]
    };
    let rings = [
        (-0.012, 0.0),
        (0.0, 1.0),
        (0.08, 0.8),
        (0.4, 0.4),
        (1.0, 0.02),
    ];
    for w in rings.windows(2) {
        for i in 0..SIDES {
            let (a, b) = (rim(i, w[0].0, w[0].1), rim(i + 1, w[0].0, w[0].1));
            let (c, d) = (rim(i, w[1].0, w[1].1), rim(i + 1, w[1].0, w[1].1));
            s.tri(a, b, d, ink, None, 0.0);
            s.tri(a, d, c, ink, None, 0.0);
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
    let (rock, stone) = super::mobs::model(&server, ROCK_GLB);
    commands.insert_resource(StarArt {
        streak: meshes.add(streak_mesh()),
        light: materials.add(StandardMaterial {
            base_color: Color::linear_rgb(14.0, 14.0, 14.0),
            unlit: true,
            fog_enabled: false,
            alpha_mode: AlphaMode::Add,
            cull_mode: None,
            ..default()
        }),
        rock,
        stone,
        hot: None,
        drawn: None,
    });
}

#[allow(clippy::too_many_arguments)]
pub fn stream(
    mut commands: Commands,
    art: Option<ResMut<StarArt>>,
    world: Option<Res<WorldId>>,
    net: NonSend<Net>,
    eye: Res<Eye>,
    time: Res<Time>,
    weather: Res<super::weather::WeatherNow>,
    gain: Res<super::rig::FlameGain>,
    mut fx: ResMut<Fx>,
    mut sound: ResMut<super::audio::Sound>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut parts: Query<(&mut Transform, &mut Visibility), Without<PointLight>>,
    mut lights: Query<&mut PointLight>,
) {
    let (Some(mut art), Some(world)) = (art, world) else {
        return; // Startup has not run yet.
    };
    let core = &net.session.core;
    let b = core.beacons[BEACON_STAR].as_ref();
    let stale = art
        .drawn
        .as_ref()
        .is_some_and(|d| b.is_none_or(|b| b.at != d.at) || commands.get_entity(d.rock).is_err());
    if stale {
        if let Some(d) = art.drawn.take() {
            for e in [d.streak, d.rock] {
                if let Ok(mut e) = commands.get_entity(e) {
                    e.despawn();
                }
            }
        }
    }
    let Some(b) = b else {
        return;
    };
    if art.hot.is_none() {
        let hot = materials.get(&art.stone).cloned().map(|mut m| {
            m.base_color = Color::srgb(0.30, 0.31, 0.31);
            m.emissive = LinearRgba::rgb(HEAT[0], HEAT[1], HEAT[2]) * GLOW;
            m.emissive_texture = m.base_color_texture.clone();
            m
        });
        art.hot = hot.map(|m| materials.add(m));
    }
    let Some(d) = &mut art.drawn else {
        // Placed next frame, once its parts can be reached.
        art.drawn = Some(place(&mut commands, &art, b, &world));
        return;
    };

    let tick = core.server_tick_est();
    let left = ((b.at as f64 - tick) / TICK_HZ as f64) as f32;
    let up = left > 0.0;
    let dist = d.lies.distance(eye.pos);
    let (dx, dz) = sim_core::yaw_dir((b.yaw as u16) << 8);
    // Back up the line it comes down.
    let back = Vec3::new(-dx * LEAN, 1.0, -dz * LEAN);
    if let Ok((mut t, mut vis)) = parts.get_mut(d.streak) {
        let seen = up && left < SEEN_S;
        if seen {
            let at = d.lies + back * (FROM_M * left / SEEN_S);
            let r = HEAD_R.max(at.distance(eye.pos) * HEAD_PER_M);
            *t = Transform::from_translation(at)
                .with_rotation(Quat::from_rotation_arc(Vec3::Y, back.normalize()))
                .with_scale(Vec3::new(r, TRAIL_M, r));
        }
        vis.set_if_neq(if seen {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
    if let Ok((_, mut vis)) = parts.get_mut(d.rock) {
        vis.set_if_neq(if up {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        });
    }

    // Landing: once, and only for somebody who was here for the fall.
    if !up && d.was_up {
        sound.play(Request::at(Cue::Blast, d.lies.to_array()));
        let mid = d.lies + Vec3::Y * 0.3;
        for (layer, n) in [(Layer::Flash, 1), (Layer::Fireball, 5)] {
            emit(&mut fx.glow, layer, n, mid, Vec3::Y, Matter::Stone);
        }
        for (layer, n) in [(Layer::Smoke, 4), (Layer::Plume, 14), (Layer::Dust, 6)] {
            emit(&mut fx.soft, layer, n, mid, Vec3::Y, Matter::Stone);
        }
    }
    d.was_up = up;
    if up {
        return;
    }

    if let Ok(mut light) = lights.get_mut(d.glow) {
        let beat = 0.8 + 0.2 * (tick as f32 / TICK_HZ as f32 * 1.3).sin();
        let want = HEAT_LUMENS * beat * gain.0;
        if light.intensity != want {
            light.intensity = want;
        }
    }
    if dist < SMOKE_FAR_M {
        d.owed = (d.owed + PUFFS * time.delta_secs()).min(3.0);
        while d.owed >= 1.0 {
            d.owed -= 1.0;
            d.puffs = d.puffs.wrapping_add(1);
            let at = d.lies + Vec3::Y * 0.6;
            super::beacons::puff(&mut fx, d.puffs, at, &weather, 0.6, super::beacons::GREY);
        }
    }
}

fn place(commands: &mut Commands, a: &StarArt, b: &protocol::WireBeacon, world: &WorldId) -> Drawn {
    let (x, y, z) = b.beacon().pos();
    let ground = super::loot::surface_y(world.seed, &world.haven, x, z);
    let lies = Vec3::new(x, if (ground - y).abs() < 0.5 { ground } else { y }, z);
    let streak = commands
        .spawn((
            WorldEntity,
            Mesh3d(a.streak.clone()),
            MeshMaterial3d(a.light.clone()),
            Transform::default(),
            Visibility::Hidden,
            NotShadowCaster,
        ))
        .id();
    let glow = commands
        .spawn((
            PointLight {
                color: Color::srgb(HEAT[0], HEAT[1], HEAT[2]),
                intensity: 0.0,
                range: 12.0,
                shadows_enabled: false,
                ..default()
            },
            Transform::from_xyz(0.0, 1.6, 0.0),
        ))
        .id();
    let rock = commands
        .spawn((
            WorldEntity,
            Mesh3d(a.rock.clone()),
            MeshMaterial3d(a.hot.as_ref().unwrap_or(&a.stone).clone()),
            Transform::from_translation(lies + Vec3::Y * ROCK_UP)
                .with_rotation(super::beacons::crate_facing(b.qx, b.qz))
                .with_scale(Vec3::splat(ROCK_K)),
            Visibility::Hidden,
        ))
        .add_child(glow)
        .id();
    Drawn {
        at: b.at,
        streak,
        rock,
        glow,
        lies,
        was_up: false,
        owed: 0.0,
        puffs: 0,
    }
}
