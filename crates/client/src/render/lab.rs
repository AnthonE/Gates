//! The labs under the island (`sim_core::lab`), drawn: each one's boxes
//! through the town's builder in its host's frame, the same boxes the sim
//! collides against, with the doors drawn apart so each stands aside while
//! the server's door mask has its bit (`ClientCore::card_doors`), and its
//! lamps, which open with the eye as a flame does (`rig::FlameGain`).

use bevy::prelude::*;
use sim_core::kit::{KitPart, NO_DOOR};
use sim_core::lab;

use super::depot::{self, Surface, SURFACES};
use super::landmarks;
use super::town::kit_meshes;
use super::{WorldEntity, WorldId};

#[derive(Component)]
pub struct LabVisual;

/// A lab's door leaf, by its bit of the open mask: hidden while it stands
/// open.
#[derive(Component)]
pub struct LabDoor(u32);

/// One of a lab's lamps, by its lumens before the eye's gain.
#[derive(Component)]
pub struct LabLamp(f32);

/// The labs' lapis lines, which glow by the same gain.
#[derive(Resource)]
pub struct LabGlow {
    lapis: Handle<StandardMaterial>,
    base: LinearRgba,
    /// The gain last written, so standing still costs nothing.
    at: Option<f32>,
}

/// The rooms' lamps: a cold work light. **(knob)**
const LAMP_COLOR: Color = Color::srgb(0.75, 0.85, 1.0);
const LAMP_LUMENS: f32 = 2500.0;
const LAMP_RANGE_M: f32 = 12.0;

/// Build the labs once per world, those this island has.
pub fn spawn(
    mut commands: Commands,
    world: Res<WorldId>,
    server: Res<AssetServer>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    drawn: Query<(), With<LabVisual>>,
) {
    if !drawn.is_empty() {
        return;
    }
    let root = commands
        .spawn((
            LabVisual,
            WorldEntity,
            Transform::IDENTITY,
            Visibility::default(),
        ))
        .id();
    let made: Vec<StandardMaterial> = SURFACES
        .iter()
        .map(|&s| depot::material(s, &server))
        .collect();
    let base = made[Surface::Lapis as usize].emissive;
    let mats: Vec<Handle<StandardMaterial>> = made.into_iter().map(|m| materials.add(m)).collect();
    commands.insert_resource(LabGlow {
        lapis: mats[Surface::Lapis as usize].clone(),
        base,
        at: None,
    });
    for (k, prefab) in lab::LABS.iter().enumerate() {
        let Some(m) = lab::host(&world.haven.marks, k) else {
            continue;
        };
        let tf = landmarks::transform(m);
        let parts = |door: u8| -> Vec<KitPart> {
            let of_door = prefab.parts.iter().filter(|p| p.door == door);
            of_door.copied().collect()
        };
        for (surface, mesh) in kit_meshes(&parts(NO_DOOR)) {
            commands.spawn((
                ChildOf(root),
                Mesh3d(meshes.add(mesh)),
                MeshMaterial3d(mats[surface as usize].clone()),
                tf,
            ));
        }
        for (door, bit) in [
            (lab::LAB_DOOR, lab::LAB_DOOR_BIT),
            (lab::SEAL_DOOR, lab::seal_bit(k)),
        ] {
            for (surface, mesh) in kit_meshes(&parts(door)) {
                commands.spawn((
                    ChildOf(root),
                    LabDoor(bit),
                    Mesh3d(meshes.add(mesh)),
                    MeshMaterial3d(mats[surface as usize].clone()),
                    tf,
                    Visibility::default(),
                ));
            }
        }
        for &(x, y, z, pct) in prefab.lights {
            let lumens = LAMP_LUMENS * pct as f32 * 0.01;
            commands.spawn((
                ChildOf(root),
                LabLamp(lumens),
                PointLight {
                    color: LAMP_COLOR,
                    intensity: 0.0,
                    range: LAMP_RANGE_M,
                    shadows_enabled: false,
                    ..default()
                },
                Transform::from_translation(tf.transform_point(Vec3::new(x, y, z))),
            ));
        }
    }
}

/// Hide each leaf while its door stands open.
pub fn doors(net: NonSend<super::Net>, mut q: Query<(&LabDoor, &mut Visibility)>) {
    let mask = net.session.core.card_doors;
    for (door, mut vis) in q.iter_mut() {
        let want = if mask & door.0 != 0 {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
        if *vis != want {
            *vis = want;
        }
    }
}

/// The lamps and the lapis lines, opened by the dark eye's gain: at their
/// own lumens the day's exposure draws them black. Only for an eye that has
/// started down: they cast no shadows, so to one on the court over them they
/// would light the keep's walls through its floor.
pub fn lamps(
    gain: Res<super::rig::FlameGain>,
    weather: Option<Res<super::weather::WeatherNow>>,
    glow: Option<ResMut<LabGlow>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut q: Query<(&LabLamp, &mut PointLight)>,
) {
    let Some(mut glow) = glow else { return };
    // Full a metre under the host's floor.
    let below = weather.map_or(0.0, |w| w.below);
    let g = gain.0 * (below * 3.0).min(1.0);
    if glow.at.is_some_and(|a| (a - g).abs() <= 0.01 * g) {
        return;
    }
    glow.at = Some(g);
    for (lamp, mut l) in q.iter_mut() {
        l.intensity = lamp.0 * g;
    }
    if let Some(m) = materials.get_mut(&glow.lapis) {
        m.emissive = glow.base * g;
    }
}
