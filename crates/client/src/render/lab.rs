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
use crate::sound::mixer::Request;
use crate::sound::Cue;

#[derive(Component)]
pub struct LabVisual;

/// A lab's door leaf, by its bit of the open mask: hidden while it stands
/// open.
#[derive(Component)]
pub struct LabDoor(u32);

/// Where a card door's leaf stands, the ziggurat's and the labs', for the
/// sound of it moving ([`heard`]).
#[derive(Component)]
pub struct LeafAt {
    bit: u32,
    at: Vec3,
    open: bool,
}

impl LeafAt {
    /// The leaf `parts` are, in the frame `tf`.
    pub fn new(bit: u32, parts: &[KitPart], tf: &Transform) -> Option<Self> {
        let b = parts.first()?.b;
        let mid = |i: usize| (b[i] + b[i + 3]) * 0.5;
        Some(Self {
            bit,
            at: tf.transform_point(Vec3::new(mid(0), mid(1), mid(2))),
            open: false,
        })
    }
}

/// One of a lab's lamps.
#[derive(Component)]
pub struct LabLamp {
    /// Its lumens before the eye's gain.
    lumens: f32,
    /// Over the stair, not in the rooms: seen from the doorway.
    stair: bool,
}

/// The labs' lapis lines.
#[derive(Resource)]
pub struct LabGlow {
    lapis: Handle<StandardMaterial>,
    /// Their glow by day.
    base: LinearRgba,
    /// The room lamps', the stair lamps' and the lines' share last written,
    /// so standing still costs nothing.
    at: Option<[f32; 3]>,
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
            if let Some(leaf) = LeafAt::new(bit, &parts(door), &tf) {
                commands.spawn((ChildOf(root), leaf));
            }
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
            commands.spawn((
                ChildOf(root),
                LabLamp {
                    lumens: LAMP_LUMENS * pct as f32 * 0.01,
                    stair: y > lab::CEIL_Y,
                },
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

/// A leaf that opens or shuts is heard at its doorway, once however many
/// meshes draw it.
pub fn heard(
    net: NonSend<super::Net>,
    mut leaves: Query<&mut LeafAt>,
    mut sound: ResMut<super::audio::Sound>,
) {
    let mask = net.session.core.card_doors;
    for mut leaf in leaves.iter_mut() {
        let open = mask & leaf.bit != 0;
        if leaf.open != open {
            leaf.open = open;
            let cue = if open {
                Cue::DoorMetalOpen
            } else {
                Cue::DoorMetalClose
            };
            sound.play(Request::at(cue, leaf.at.to_array()));
        }
    }
}

/// The lamps, opened by the dark eye's gain: at their own lumens the day's
/// exposure draws them black. They cast no shadows, so the rooms' are out
/// until the eye has started down, or they would light the court over them
/// through its floor; a stair's is lit for whoever looks down it. The lapis
/// lines glow as the town's do at night: they are seen, and light nothing.
#[allow(clippy::too_many_arguments)]
pub fn lamps(
    gain: Res<super::rig::FlameGain>,
    weather: Option<Res<super::weather::WeatherNow>>,
    world: Res<WorldId>,
    eye: Res<super::Eye>,
    net: NonSend<super::Net>,
    glow: Option<ResMut<LabGlow>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut q: Query<(&LabLamp, &mut PointLight)>,
) {
    let Some(mut glow) = glow else { return };
    let below = weather.map_or(0.0, |w| w.below);
    let seen = lab::stair_seen(
        &world.haven.marks,
        net.session.core.card_doors,
        eye.pos.x,
        eye.pos.y - super::EYE_HEIGHT,
        eye.pos.z,
    );
    // Full a metre under the host's floor.
    let rooms = gain.0 * (below * 3.0).min(1.0);
    let now = [rooms, rooms.max(gain.0 * seen), below];
    if glow
        .at
        .is_some_and(|was| (0..3).all(|i| (was[i] - now[i]).abs() <= 0.01 * now[i]))
    {
        return;
    }
    glow.at = Some(now);
    for (lamp, mut l) in q.iter_mut() {
        l.intensity = lamp.lumens * now[usize::from(lamp.stair)];
    }
    if let Some(m) = materials.get_mut(&glow.lapis) {
        m.emissive = glow.base.mix(&super::gate_fx::LAPIS_NIGHT, below);
    }
}
