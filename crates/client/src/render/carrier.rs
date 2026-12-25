//! A carrier (`sim_core::mob::MOB_CARRIER`), drawn: the stag under a load. A sawbuck
//! pack frame, two canvas panniers, a tarped bale roped on top and a bedroll
//! over it, built here in the saddle's own frame (the back's surface at the
//! origin, +Z the animal's nose). It rides the back's bone while the animal
//! walks and lies tipped off behind the carcass when it falls.

use bevy::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy::prelude::*;

use super::beasts::{rest_in_bone, FelBones, Skinned, TIERS};
use super::props::{linear, Soup};

/// On a living carrier's root.
#[derive(Component)]
pub struct Carrier;

/// On a carrier's carcass.
#[derive(Component)]
pub struct Fallen;

/// Its load is on it.
#[derive(Component)]
pub struct Loaded;

/// The stag's back above its feet at the saddle, by fel tier, metres,
/// measured off `models/mob/fel/stag_*.glb` (`tests/beasts.rs`), and the
/// rigid kit's.
pub const BACK_Y: [f32; TIERS] = [1.19, 1.08, 1.11];
const RIGID_BACK_Y: f32 = 1.06;
/// The saddle, ahead of the animal's middle.
pub const SADDLE_Z: f32 = 0.06;

const CANVAS: u32 = 0x9a8660;
const CANVAS_DARK: u32 = 0x73634a;
const TARP: u32 = 0x4d5646;
const ROLL: u32 = 0x7b4a38;
const ROPE: u32 = 0xc2a878;
const POLE: u32 = 0x5d432b;
const PAD: u32 = 0x4a3b30;

/// Where the panniers hang: half their centres' spread, and the bottom of
/// one below the back.
const PANNIER_X: f32 = 0.355;
const PANNIER_H: Vec3 = Vec3::new(0.125, 0.215, 0.25);
const PANNIER_Y: f32 = -0.215;

/// `c` darkened toward the bottom of what stands `lo..hi`: its own shade.
fn shade(hex: u32, lo: f32, hi: f32) -> impl Fn(Vec3) -> [f32; 4] + Copy {
    let c = linear(hex);
    move |p: Vec3| {
        let k = 0.55 + 0.45 * ((p.y - lo) / (hi - lo)).clamp(0.0, 1.0);
        [c[0] * k, c[1] * k, c[2] * k, 1.0]
    }
}

/// A stuffed bag: a box with its corners and faces rounded out, `h` its
/// half-extents. `square` 1 is a ball, toward 0 a box.
fn sack(s: &mut Soup, at: Vec3, h: Vec3, square: f32, hex: u32) {
    use std::f32::consts::{PI, TAU};
    const U: usize = 16;
    const V: usize = 10;
    let pow = |x: f32| x.signum() * x.abs().powf(square);
    let p = |i: usize, j: usize| {
        let (a, b) = (i as f32 / U as f32 * TAU, (j as f32 / V as f32 - 0.5) * PI);
        // A little slumped: wider below its middle than above it.
        let slump = 1.0 - 0.07 * b.sin();
        at + Vec3::new(
            h.x * pow(b.cos()) * pow(a.sin()) * slump,
            h.y * pow(b.sin()),
            h.z * pow(b.cos()) * pow(a.cos()) * slump,
        )
    };
    let col = shade(hex, at.y - h.y, at.y + h.y);
    for i in 0..U {
        for j in 0..V {
            let q = [p(i, j), p(i + 1, j), p(i + 1, j + 1), p(i, j + 1)];
            if j > 0 {
                s.tri(q[0], q[1], q[2], col, Some(at), 0.45);
            }
            if j + 1 < V {
                s.tri(q[0], q[2], q[3], col, Some(at), 0.45);
            }
        }
    }
}

/// A round bar through `path`, `r` thick: a pole, a rope.
fn bar(s: &mut Soup, path: &[Vec3], r: f32, hex: u32) {
    const N: usize = 6;
    let c = linear(hex);
    let col = move |_: Vec3| [c[0], c[1], c[2], 1.0];
    let last = path.len() - 1;
    let ring = |i: usize| -> [Vec3; N] {
        let t = (path[(i + 1).min(last)] - path[i.saturating_sub(1)]).normalize_or(Vec3::Y);
        let a = if t.x.abs() < 0.9 { Vec3::X } else { Vec3::Z };
        let u = t.cross(a).normalize_or(Vec3::Y);
        let v = t.cross(u);
        std::array::from_fn(|k| {
            let (sn, cs) = (k as f32 / N as f32 * std::f32::consts::TAU).sin_cos();
            path[i] + (u * cs + v * sn) * r
        })
    };
    for i in 0..last {
        let (a, b) = (ring(i), ring(i + 1));
        let mid = (path[i] + path[i + 1]) * 0.5;
        for k in 0..N {
            let n = (k + 1) % N;
            s.tri(a[k], a[n], b[n], col, Some(mid), 0.3);
            s.tri(a[k], b[n], b[k], col, Some(mid), 0.3);
        }
    }
    // The ends, closed.
    for (i, flip) in [(0, true), (last, false)] {
        let e = ring(i);
        for k in 1..N - 1 {
            let (b, c) = if flip {
                (e[k + 1], e[k])
            } else {
                (e[k], e[k + 1])
            };
            s.tri(e[0], b, c, col, None, 0.0);
        }
    }
}

/// The whole load as one mesh, colour in its vertices.
pub fn load_mesh() -> Mesh {
    let mut s = Soup::default();
    let v = Vec3::new;
    // The pad on the back, and a flap down each side under the panniers.
    sack(&mut s, v(0.0, 0.005, 0.0), v(0.19, 0.035, 0.33), 0.5, PAD);
    for side in [-1.0f32, 1.0] {
        sack(
            &mut s,
            v(side * 0.2, -0.13, 0.0),
            v(0.03, 0.16, 0.3),
            0.5,
            PAD,
        );
    }
    // The sawbucks: a pair of crossed poles fore and aft, and the rails
    // that tie them.
    for z in [-0.21f32, 0.21] {
        for side in [-1.0f32, 1.0] {
            let foot = v(side * 0.25, -0.16, z + side * 0.012);
            let horn = v(-side * 0.13, 0.27, z + side * 0.012);
            bar(&mut s, &[foot, horn], 0.02, POLE);
        }
    }
    for side in [-1.0f32, 1.0] {
        for (x, y) in [(0.215, -0.10), (0.10, 0.235)] {
            let (a, b) = (v(side * x, y, -0.29), v(side * x, y, 0.29));
            bar(&mut s, &[a, b], 0.017, POLE);
        }
    }
    // A pannier each side: the bag, its lid, and the strap over the lid.
    for side in [-1.0f32, 1.0] {
        let c = v(side * PANNIER_X, PANNIER_Y, 0.0);
        sack(&mut s, c, PANNIER_H, 0.42, CANVAS);
        let lid = v(side * PANNIER_X, PANNIER_Y + PANNIER_H.y - 0.05, 0.0);
        let h = v(PANNIER_H.x + 0.014, 0.065, PANNIER_H.z + 0.014);
        sack(&mut s, lid, h, 0.36, CANVAS_DARK);
        for z in [-0.13f32, 0.13] {
            let out = side * (PANNIER_X + PANNIER_H.x + 0.012);
            let strap = [
                v(side * 0.12, 0.06, z),
                v(side * PANNIER_X, 0.052, z),
                v(out, -0.05, z),
                v(out + side * 0.004, -0.2, z),
                v(out - side * 0.012, -0.36, z),
            ];
            bar(&mut s, &strap, 0.011, PAD);
        }
    }
    // The bale in the horns' crook, and the bedroll lashed along it.
    sack(&mut s, v(0.0, 0.26, 0.0), v(0.215, 0.15, 0.32), 0.45, TARP);
    sack(
        &mut s,
        v(0.0, 0.465, -0.02),
        v(0.29, 0.075, 0.085),
        0.55,
        ROLL,
    );
    // The ropes: two round the bale and the roll, down under each pannier's
    // lid, and one end to end.
    for z in [-0.09f32, 0.05] {
        let rope = [
            v(-0.40, 0.02, z),
            v(-0.235, 0.14, z),
            v(-0.225, 0.33, z),
            v(-0.17, 0.425, z),
            v(-0.12, 0.545, z),
            v(0.12, 0.545, z),
            v(0.17, 0.425, z),
            v(0.225, 0.33, z),
            v(0.235, 0.14, z),
            v(0.40, 0.02, z),
        ];
        bar(&mut s, &rope, 0.0125, ROPE);
    }
    for x in [-0.09f32, 0.09] {
        let rope = [
            v(x, 0.10, 0.31),
            v(x, 0.24, 0.335),
            v(x, 0.37, 0.27),
            v(x, 0.43, 0.10),
            v(x, 0.43, -0.13),
            v(x, 0.37, -0.27),
            v(x, 0.24, -0.335),
            v(x, 0.10, -0.31),
        ];
        bar(&mut s, &rope, 0.0125, ROPE);
    }
    s.mesh_unmapped()
}

/// Where the load lies by its carcass (`beasts::BEAST_CARCASS_GLB`'s frame:
/// the animal on its right side, its back at x ≈ −0.7): tipped off the back
/// onto its own right pannier.
fn fallen_at() -> Transform {
    Transform::from_xyz(-0.52, 0.47, 0.12)
        .with_rotation(Quat::from_rotation_y(0.12) * Quat::from_rotation_z(-1.38))
}

/// Put the load on every carrier: on the back's bone once the model's
/// skeleton is known, on the rigid kit's back until then, and beside a
/// carcass.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn load(
    mut commands: Commands,
    mut kit: Local<Option<(Handle<Mesh>, Handle<StandardMaterial>)>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    alive: Query<(Entity, Option<&Skinned>, Option<&FelBones>), (With<Carrier>, Without<Loaded>)>,
    dead: Query<Entity, (With<Fallen>, Without<Loaded>)>,
    children: Query<&Children>,
    skins: Query<&SkinnedMesh>,
    poses: Res<Assets<SkinnedMeshInverseBindposes>>,
) {
    let saddle = |y: f32| Transform::from_xyz(0.0, y, SADDLE_Z);
    let on = alive
        .iter()
        .filter_map(|(root, skinned, bones)| match (skinned, bones) {
            (None, _) => Some((root, root, saddle(RIGID_BACK_Y))),
            (Some(s), Some(b)) => {
                let at = saddle(BACK_Y[s.tier]);
                let t = rest_in_bone(root, b.back[1], at, &children, &skins, &poses)?;
                Some((root, b.back[1], t))
            }
            _ => None,
        })
        .chain(dead.iter().map(|e| (e, e, fallen_at())));
    for (root, parent, at) in on {
        let (mesh, mat) = kit.get_or_insert_with(|| {
            (
                meshes.add(load_mesh()),
                materials.add(StandardMaterial {
                    base_color: Color::WHITE,
                    perceptual_roughness: 0.93,
                    reflectance: super::fresnel::DIELECTRIC,
                    ..default()
                }),
            )
        });
        commands.spawn((
            ChildOf(parent),
            Mesh3d(mesh.clone()),
            MeshMaterial3d(mat.clone()),
            at,
        ));
        commands.entity(root).insert(Loaded);
    }
}
