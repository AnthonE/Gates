//! What lives in the labs (`sim_core::lab`), drawn. The lurcher
//! (`mob::MOB_LURCHER`) is the wolf's plain model gone low, long and bare,
//! pale where a stray is black, with no eyes in its head and two tall ears on
//! it: it stands dead still but for the head, which snaps from one thing to
//! the next, and goes along rolling from side to side. The warden
//! (`mob::MOB_WARDEN`) is the pig's at over half as big again, plated along
//! its back in the labs' own dark stone, with their blue between the plates.

use bevy::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use super::beasts::{rest_in_bone, FelBones};
use super::guise::{Coat, Trim};
use super::mobs::Gait;
use super::props::{linear, Soup};
use crate::sound::voice::hash01;

/// The wolf's model, low and long (`content/mobs.toml` `body_h_cm`, held by
/// `tests/mob_volume.rs`).
pub const LURCHER_SCALE: Vec3 = Vec3::new(1.04, 0.88, 1.15);
/// The pig's, as `body_h_cm` stands the warden.
pub const WARDEN_SCALE: f32 = 1.7;
/// Bare hide. **(knob)**
pub const LURCHER_HIDE: Color = Color::linear_rgb(0.50, 0.43, 0.37);
/// What the warden's hide keeps of the pig's.
pub const WARDEN_COAT: [f32; 3] = [0.16, 0.17, 0.2];
/// The rate the breathing clip plays at, standing: a lurcher does not.
pub const LURCHER_STILL_RATE: f32 = 0.0;
pub const WARDEN_STILL_RATE: f32 = 0.45;

/// On a living lurcher's root, and a warden's.
#[derive(Component)]
pub struct Lurcher;
#[derive(Component)]
pub struct Warden;
/// On a carcass drawn in a coat.
#[derive(Component)]
pub struct Dead;
/// Its ears, or its plates, are on it.
#[derive(Component)]
pub struct Fitted;

/// Where an ear stands on the wolf's skull at rest, one side; the other
/// mirrors. Held to the model by `tests/beasts.rs`.
pub const EAR_AT: Vec3 = Vec3::new(0.05, 0.86, 0.60);
pub const EAR_LEN_M: f32 = 0.36;
const EAR_HALF_M: f32 = 0.05;
/// How far an ear leans out and back, radians.
const EAR_OUT_RAD: f32 = 0.42;
const EAR_BACK_RAD: f32 = 0.5;

/// One ear: a long hollow blade, its root at the origin, its tip up, its
/// mouth to +Z. Drawn from both sides.
pub fn ear_mesh() -> Mesh {
    const N: usize = 10;
    const U: usize = 4;
    let (mut pos, mut col, mut idx) = (Vec::new(), Vec::new(), Vec::new());
    for i in 0..=N {
        let t = i as f32 / N as f32;
        // A hare's: wide low down, drawn out to a point.
        let half = EAR_HALF_M * 1.6 * (t + 0.22).sqrt() * (1.0 - t).powf(0.75);
        for j in 0..=U {
            let u = j as f32 / U as f32 * 2.0 - 1.0;
            // Cupped: its edges stand forward of its spine, less at the tip.
            let cup = 0.05 * u * u * (1.0 - 0.6 * t);
            pos.push([half * u, EAR_LEN_M * t, cup - 0.07 * t * t]);
            // The hide's own colour at the rim, raw down the hollow.
            let raw = 0.55 * (1.0 - u.abs());
            col.push([0.48 - 0.12 * raw, 0.41 - 0.3 * raw, 0.35 - 0.28 * raw, 1.0]);
        }
    }
    let row = U as u32 + 1;
    for i in 0..N as u32 {
        for j in 0..U as u32 {
            let a = i * row + j;
            idx.extend([a, a + 1, a + row, a + 1, a + row + 1, a + row]);
        }
    }
    Mesh::new(PrimitiveTopology::TriangleList, default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, pos)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, col)
        .with_inserted_indices(Indices::U32(idx))
        .with_computed_smooth_normals()
}

/// An ear in the wolf's own frame at rest, `side` ±1.
fn ear_at(side: f32) -> Transform {
    Transform::from_translation(Vec3::new(side * EAR_AT.x, EAR_AT.y, EAR_AT.z)).with_rotation(
        Quat::from_rotation_z(-side * EAR_OUT_RAD) * Quat::from_rotation_x(-EAR_BACK_RAD),
    )
}

/// Where `at`, on a standing model whose back is `h` up and whose flanks are
/// `half` out, lies on its carcass (`beasts::BEAST_CARCASS_GLB`): on its
/// side, its back along x = 0 and its legs toward −X.
pub fn lain(at: Transform, h: f32, half: f32) -> Transform {
    Transform::from_xyz(-h, half, 0.0)
        .with_rotation(Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2))
        * at
}

/// The wolf's back and flank, and the pig's, as [`lain`] asks for them; a
/// dead wolf's head hangs, and the ears with it.
pub const WOLF_LAIN: (f32, f32) = (0.93, 0.16);
pub const PIG_LAIN: (f32, f32) = (0.82, 0.2);

/// Put the ears on every lurcher once its model's skeleton is known, and set
/// its head listening; and on its carcass where it lies.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn ears(
    mut commands: Commands,
    mut kit: Local<Option<(Handle<Mesh>, Handle<StandardMaterial>)>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    alive: Query<(Entity, &FelBones), (With<Lurcher>, Without<Fitted>)>,
    dead: Query<(Entity, &Coat), (With<Dead>, Without<Fitted>)>,
    children: Query<&Children>,
    skins: Query<&SkinnedMesh>,
    poses: Res<Assets<SkinnedMeshInverseBindposes>>,
) {
    let on = alive.iter().map(|(root, b)| (root, Some(b.head))).chain(
        dead.iter()
            .filter(|(_, c)| **c == Coat::Lurcher)
            .map(|(e, _)| (e, None)),
    );
    for (root, head) in on {
        let rest = |at: Transform| match head {
            Some(head) => rest_in_bone(root, head, at, &children, &skins, &poses),
            None => Some(lain(at, WOLF_LAIN.0, WOLF_LAIN.1)),
        };
        let Some(frame) = rest(Transform::IDENTITY) else {
            continue;
        };
        let (mesh, mat) = kit.get_or_insert_with(|| {
            (
                meshes.add(ear_mesh()),
                materials.add(StandardMaterial {
                    base_color: Color::WHITE,
                    perceptual_roughness: 0.6,
                    reflectance: super::fresnel::DIELECTRIC,
                    double_sided: true,
                    cull_mode: None,
                    ..default()
                }),
            )
        });
        for side in [-1.0f32, 1.0] {
            if let Some(t) = rest(ear_at(side)) {
                commands.spawn((
                    ChildOf(head.unwrap_or(root)),
                    Trim,
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(mat.clone()),
                    t,
                ));
            }
        }
        commands.entity(root).insert(Fitted);
        if let Some(head) = head {
            commands.entity(root).insert(Listening {
                head,
                frame: frame.rotation,
                clip: Quat::IDENTITY,
                written: Quat::IDENTITY,
                at: Vec3::ZERO,
            });
        }
    }
}

/// A lurcher's head over its clip: the bone, the body's axes in its frame,
/// what the clip last wrote there and what [`listen`] did, and the turn it
/// holds (yaw, pitch, roll).
#[derive(Component)]
pub struct Listening {
    head: Entity,
    frame: Quat,
    clip: Quat,
    written: Quat,
    at: Vec3,
}

/// How long it holds one way of listening before the next, seconds.
pub const LISTEN_HOLD_S: f32 = 0.85;
/// How fast the head gets there, 1/s: a snap.
const LISTEN_SNAP: f32 = 26.0;

/// Where a lurcher's head is turned (yaw, pitch, roll, radians; pitch down is
/// positive) at `time`, `seed` its own: standing, held to one side then
/// another, never the same length twice running; going, low and swinging
/// with its stride.
pub fn listening(seed: u32, time: f32, speed: f32, phase: f32) -> Vec3 {
    if speed > 0.4 {
        return Vec3::new(0.3 * phase.sin(), 0.35, -0.2 * phase.sin());
    }
    let beat = (time / LISTEN_HOLD_S + hash01(seed, 0) * 8.0).max(0.0);
    let k = beat as u32;
    // One beat in three is held through.
    let k = if hash01(seed, k) < 0.33 {
        k.saturating_sub(1)
    } else {
        k
    };
    let d = |n: u32| hash01(seed ^ (n << 16), k) * 2.0 - 1.0;
    Vec3::new(1.0 * d(1), 0.12 + 0.2 * d(2), 0.5 * d(3))
}

/// Turn each lurcher's head, over the clip (`stray::cock`'s window).
pub fn listen(
    time: Res<Time>,
    mut heads: Query<(Entity, &mut Listening, &Gait)>,
    mut bones: Query<&mut Transform>,
) {
    let k = 1.0 - (-LISTEN_SNAP * time.delta_secs()).exp();
    for (e, mut l, gait) in &mut heads {
        let Ok(mut t) = bones.get_mut(l.head) else {
            continue;
        };
        // A bone the clip did not rewrite this frame still has the last turn
        // in it: a lurcher standing still plays nothing.
        if t.rotation != l.written {
            l.clip = t.rotation;
        }
        let want = listening(e.index_u32(), time.elapsed_secs(), gait.speed, gait.phase);
        l.at = l.at + (want - l.at) * k;
        let turn = Quat::from_rotation_y(l.at.x)
            * Quat::from_rotation_x(l.at.y)
            * Quat::from_rotation_z(l.at.z);
        t.rotation = (l.clip * (l.frame * turn * l.frame.inverse())).normalize();
        l.written = t.rotation;
    }
}

/// What an animal's body does with its stride on top of its clip: a lurcher
/// throws itself from side to side, a warden rolls its weight over each step.
pub fn sway(coat: Option<Coat>, gait: &Gait) -> Quat {
    let (roll, yaw, pitch) = match coat {
        Some(Coat::Lurcher) => (0.2, 0.12, 0.07),
        Some(Coat::Warden) => (0.05, 0.02, 0.015),
        _ => return Quat::IDENTITY,
    };
    let k = (gait.speed / 0.9).clamp(0.0, 1.0);
    let s = gait.phase.sin();
    Quat::from_rotation_y(yaw * k * s)
        * Quat::from_rotation_x(pitch * k * (2.0 * gait.phase).sin())
        * Quat::from_rotation_z(roll * k * s)
}

/// The warden's plates along the pig's back: where each runs, nose-ward, and
/// how high the back is under its two ends, metres in the model's own frame.
/// Held to the model by `tests/beasts.rs`.
pub const PLATES: [[f32; 4]; 4] = [
    [-0.36, -0.155, 0.66, 0.715],
    [-0.143, 0.062, 0.72, 0.765],
    [0.074, 0.278, 0.775, 0.815],
    [0.29, 0.47, 0.815, 0.80],
];
/// How thick a plate is, and how far its nose-ward edge stands off the hide:
/// they lap like shingles.
const PLATE_M: f32 = 0.034;
const LIFT_M: f32 = 0.022;
/// How far off the hide the line between two plates lies.
const GLOW_M: f32 = 0.03;
const STONE: u32 = 0x2b2d33;

/// Half the back's section at a plate's end, from the ridge down the flank:
/// out from the middle and down from the top, metres.
const RIB: [[f32; 2]; 3] = [[0.0, -0.012], [0.125, 0.02], [0.205, 0.2]];

/// A slab between `q` (its outer face, wound outward) and the same `t` in.
fn slab(s: &mut Soup, q: [Vec3; 4], t: f32) {
    let n = (q[1] - q[0]).cross(q[2] - q[0]).normalize_or_zero();
    let i = q.map(|p| p - n * t);
    let c = linear(STONE);
    let col = move |p: Vec3| {
        let k = 0.75 + 0.6 * (p.x.abs() * 7.0 + p.z * 13.0).sin().abs();
        [c[0] * k, c[1] * k, c[2] * k, 1.0]
    };
    // The underside too: its raised edge shows it.
    let mut quad = |a: Vec3, b: Vec3, c: Vec3, d: Vec3| {
        s.tri(a, b, c, col, None, 0.0);
        s.tri(a, c, d, col, None, 0.0);
    };
    quad(q[0], q[1], q[2], q[3]);
    quad(i[3], i[2], i[1], i[0]);
    for k in 0..4 {
        let j = (k + 1) % 4;
        quad(q[k], i[k], i[j], q[j]);
    }
}

/// The plates' stone, and the line burning in the gaps between them.
pub fn plate_meshes() -> [Mesh; 2] {
    let mut stone = Soup::default();
    let mut glow = Soup::default();
    let white = |_: Vec3| [1.0f32; 4];
    for (i, p) in PLATES.iter().enumerate() {
        let at = |rib: usize, side: f32, z: f32, y: f32, off: f32| {
            // The two halves meet along the ridge.
            let out = if rib == 0 { 0.0 } else { off * 0.6 };
            Vec3::new(side * (RIB[rib][0] + out), y - RIB[rib][1] + off, z)
        };
        for side in [-1.0f32, 1.0] {
            for r in 0..2 {
                // No two quite the same length, so the line between is broken.
                let trim = 0.004 * r as f32 + 0.006 * hash01(i as u32, r as u32 + 7);
                let (z0, z1) = (p[0] + trim, p[1] - trim);
                let (back, front) = (PLATE_M, PLATE_M + LIFT_M);
                let gap = if r == 0 { 0.0 } else { 0.012 };
                let mut q = [
                    at(r, side, z0, p[2], back) + Vec3::Y * -gap,
                    at(r, side, z1, p[3], front) + Vec3::Y * -gap,
                    at(r + 1, side, z1, p[3], front),
                    at(r + 1, side, z0, p[2], back),
                ];
                if side < 0.0 {
                    q.reverse();
                }
                slab(&mut stone, q, PLATE_M);
            }
        }
        // The line in the gap before the next plate, over the back and down.
        let Some(next) = PLATES.get(i + 1) else { break };
        let (z0, z1) = (p[1] - 0.02, next[0] + 0.02);
        for side in [-1.0f32, 1.0] {
            for r in 0..2 {
                let mut q = [
                    at(r, side, z0, p[3], GLOW_M),
                    at(r, side, z1, next[2], GLOW_M),
                    at(r + 1, side, z1, next[2], GLOW_M),
                    at(r + 1, side, z0, p[3], GLOW_M),
                ];
                if side < 0.0 {
                    q.reverse();
                }
                glow.tri(q[0], q[1], q[2], white, None, 0.0);
                glow.tri(q[0], q[2], q[3], white, None, 0.0);
            }
        }
    }
    [stone.mesh_unmapped(), glow.mesh_unmapped()]
}

/// Put the plates on every warden: on its back's bone once the model's
/// skeleton is known, and on its carcass where it lies.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn plates(
    mut commands: Commands,
    mut kit: Local<Option<[(Handle<Mesh>, Handle<StandardMaterial>); 2]>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    alive: Query<(Entity, &FelBones), (With<Warden>, Without<Fitted>)>,
    dead: Query<(Entity, &Coat), (With<Dead>, Without<Fitted>)>,
    children: Query<&Children>,
    skins: Query<&SkinnedMesh>,
    poses: Res<Assets<SkinnedMeshInverseBindposes>>,
) {
    let on = alive
        .iter()
        .filter_map(|(root, b)| {
            let bone = b.back[1];
            let t = rest_in_bone(root, bone, Transform::IDENTITY, &children, &skins, &poses)?;
            Some((root, bone, t, true))
        })
        .chain(
            dead.iter()
                .filter(|(_, c)| **c == Coat::Warden)
                .map(|(e, _)| {
                    (
                        e,
                        e,
                        lain(Transform::IDENTITY, PIG_LAIN.0, PIG_LAIN.1),
                        false,
                    )
                }),
        );
    for (root, parent, at, lit) in on {
        let kit = kit.get_or_insert_with(|| {
            let [stone, glow] = plate_meshes();
            [
                (
                    meshes.add(stone),
                    materials.add(StandardMaterial {
                        base_color: Color::WHITE,
                        perceptual_roughness: 0.82,
                        reflectance: super::fresnel::DIELECTRIC,
                        double_sided: true,
                        cull_mode: None,
                        ..default()
                    }),
                ),
                (
                    meshes.add(glow),
                    materials.add(StandardMaterial {
                        base_color: Color::BLACK,
                        emissive: super::gate_fx::LAPIS_NIGHT,
                        ..default()
                    }),
                ),
            ]
        });
        // The line goes out when it dies.
        for (mesh, mat) in kit.iter().take(1 + usize::from(lit)) {
            commands.spawn((
                ChildOf(parent),
                Trim,
                Mesh3d(mesh.clone()),
                MeshMaterial3d(mat.clone()),
                at,
            ));
        }
        commands.entity(root).insert(Fitted);
    }
}
