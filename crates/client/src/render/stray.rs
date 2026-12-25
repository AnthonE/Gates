//! A stray (`mob::MOB_STRAY`), drawn: the wolf from before the corruption,
//! gone black. By the time one is out every wolf on the island is horned and
//! burning green, so a sleek dark animal with nothing alight on it but two
//! pale points is told at once. It stands taller and narrower than a wolf,
//! holds its head cocked, and between strides hardly breathes.
//!
//! The sim's animal is a wolf-shaped thing with its own row
//! (`content/mobs.toml`); everything here is what it wears.

use bevy::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy::prelude::*;

use super::beasts::{rest_in_bone, FelBones};
use super::guise::Trim;

/// The wolf's model, stretched: narrower, taller, longer. The height is the
/// sim's hit volume over the wolf's (`tests/mob_volume.rs`).
pub const SCALE: Vec3 = Vec3::new(0.86, 1.106, 1.12);
/// What its coat keeps of the wolf's: near nothing, and that cold. **(knob)**
pub const COAT: [f32; 3] = [0.13, 0.14, 0.18];
/// Its eyes: where they sit on the wolf's skull at rest (one side; the other
/// mirrors), how big, and how pale. **(knob)**
pub const EYE_AT: Vec3 = Vec3::new(0.083, 0.803, 0.766);
pub const EYE_R_M: f32 = 0.014;
const EYE_GLOW: LinearRgba = LinearRgba::rgb(2.6, 3.5, 4.4);
/// How its head hangs, radians: rolled over to one side, nose down a little.
const COCK_RAD: f32 = 0.5;
const DROOP_RAD: f32 = 0.2;
/// The rate its breathing plays at, standing: all but still.
pub const STILL_RATE: f32 = 0.12;

/// On the root of a living one.
#[derive(Component)]
pub struct Stray;

/// The head bone's turn in its own frame, and what [`cock`] last wrote.
#[derive(Component)]
pub struct Cocked {
    head: Entity,
    turn: Quat,
    written: Quat,
}

/// Give a stray its eyes and find how its head hangs, once its model's
/// skeleton is known.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn face(
    mut commands: Commands,
    mut eye: Local<Option<(Handle<Mesh>, Handle<StandardMaterial>)>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    strays: Query<(Entity, &FelBones), (With<Stray>, Without<Cocked>)>,
    children: Query<&Children>,
    skins: Query<&SkinnedMesh>,
    poses: Res<Assets<SkinnedMeshInverseBindposes>>,
) {
    for (root, bones) in &strays {
        let rest = |at: Transform| rest_in_bone(root, bones.head, at, &children, &skins, &poses);
        let Some(frame) = rest(Transform::IDENTITY) else {
            continue;
        };
        let (mesh, mat) = eye.get_or_insert_with(|| {
            (
                meshes.add(Sphere::new(EYE_R_M).mesh().ico(2).expect("a small sphere")),
                materials.add(StandardMaterial {
                    base_color: Color::BLACK,
                    emissive: EYE_GLOW,
                    ..default()
                }),
            )
        });
        for side in [-1.0f32, 1.0] {
            let at = Transform::from_xyz(side * EYE_AT.x, EYE_AT.y, EYE_AT.z);
            if let Some(t) = rest(at) {
                commands.spawn((
                    ChildOf(bones.head),
                    Mesh3d(mesh.clone()),
                    Trim,
                    MeshMaterial3d(mat.clone()),
                    t,
                    bevy::light::NotShadowCaster,
                ));
            }
        }
        // The turn is about the body's axes; `frame` carries it into the
        // bone's own, where it composes after whatever the clip wrote.
        let turn = Quat::from_rotation_z(COCK_RAD) * Quat::from_rotation_x(DROOP_RAD);
        commands.entity(root).insert(Cocked {
            head: bones.head,
            turn: (frame.rotation * turn * frame.rotation.inverse()).normalize(),
            written: Quat::IDENTITY,
        });
    }
}

/// Hang the head to one side, over the clip (`anim::pose_spine`'s window). A
/// bone the clip did not rewrite this frame already has the turn in it.
pub fn cock(mut strays: Query<&mut Cocked>, mut bones: Query<&mut Transform>) {
    for mut c in &mut strays {
        let Ok(mut t) = bones.get_mut(c.head) else {
            continue;
        };
        if t.rotation == c.written {
            continue;
        }
        t.rotation = (t.rotation * c.turn).normalize();
        c.written = t.rotation;
    }
}
