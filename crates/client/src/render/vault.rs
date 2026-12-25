//! A sealed vault (`Occupant::Vault`), drawn: a block of the ziggurat's own
//! obsidian round a doorway, and in it two leaves of riveted steel that meet
//! at a gilt seam and have no handle. They swing into the block once THE
//! SEVERED GATE is open (`ArcView::gate_open`, the rule the sim opens the
//! vault by), on a dark recess. Drawing only: the block is solid either way.
//!
//! `props.rs` stands the block up with its chunk, wearing a plain dark stone;
//! [`fit`] hangs the rest on it, so an emptied vault takes its door with it.

use bevy::prelude::*;
use sim_core::terrain::VAULT_BOXES;

use super::decal::Marks;
use super::depot::{self, Surface, SURFACES};
use super::props::{Fellable, Soup};
use super::weathering::{self, Dressed, MonumentMaterial};

/// The block's half-extents in plan and its top, off the sim's box.
const HX: f32 = VAULT_BOXES[0][3] * 0.5;
const HZ: f32 = VAULT_BOXES[0][5] * 0.5;
const TOP: f32 = VAULT_BOXES[0][4];
/// How far the block goes into the ground, so none of its corners stands on
/// air on a slope.
const FOOTING_M: f32 = 0.6;
/// The doorway: a leaf's width (half the clear opening), sill and head.
pub const LEAF_W: f32 = 0.85;
pub const SILL_M: f32 = 0.10;
pub const HEAD_M: f32 = 2.50;
/// The jambs stand this far inside the plinth and the capstone.
const SHAFT_IN_M: f32 = 0.04;
/// Where the leaves hang: the pivot's z, set back in the reveal, and the
/// half-thickness of a leaf's plate.
const HINGE_Z: f32 = 0.42;
const LEAF_T: f32 = 0.05;
/// The recess's back wall. A leaf swung in clears it.
const BACK_Z: f32 = -0.45;
/// How far a leaf swings in, radians, and how long it takes, seconds: steel
/// that weight does not fling itself open. **(knob)**
pub const OPEN_RAD: f32 = 1.42;
const OPEN_S: f32 = 5.0;

/// Steel's own linear colours: the plate, the straps and frame, the studs.
const PLATE: [f32; 3] = [0.34, 0.36, 0.39];
const STRAP: [f32; 3] = [0.17, 0.18, 0.20];
const STUD: [f32; 3] = [0.46, 0.48, 0.51];
/// The hinges' heights, the straps' centres.
const HINGES: [f32; 3] = [0.44, 1.30, 2.16];
const STRAP_LEN_M: f32 = 0.46;

type Kit = [Soup; SURFACES.len()];

/// A block standing in a chunk, waiting for (or wearing) its door.
#[derive(Component)]
pub struct VaultBody;

/// One leaf: which side it hangs on (−1 the block's −X), and how far open it
/// stands, `None` until the arc is known.
#[derive(Component)]
pub struct VaultLeaf {
    pub side: f32,
    open: Option<f32>,
}

/// The obsidian: a plinth, two jambs, the back of the recess and a capstone.
/// Its corners and its top are the sim's box (`tests/greybox.rs`).
pub fn block_mesh() -> Mesh {
    let mut s = depot::kit();
    let (jx, jz) = (HX - SHAFT_IN_M, HZ - SHAFT_IN_M);
    for b in [
        [-HX, -FOOTING_M, -HZ, HX, SILL_M, HZ],
        [-jx, SILL_M, -jz, -LEAF_W, HEAD_M, jz],
        [LEAF_W, SILL_M, -jz, jx, HEAD_M, jz],
        [-LEAF_W, SILL_M, -jz, LEAF_W, HEAD_M, BACK_Z],
        [-HX, HEAD_M, -HZ, HX, TOP, HZ],
    ] {
        depot::cuboid(&mut s, b, Surface::Obsidian, [1.0; 3]);
    }
    one(s)
}

/// The only surface in `s`.
fn one(s: Kit) -> Mesh {
    depot::finish(s).swap_remove(0).1
}

/// A flat-headed stud on a face looking down +Z at `at`.
fn stud(s: &mut Kit, at: Vec3, r: f32) {
    let ring = |r: f32, z: f32| -> [Vec3; 6] {
        std::array::from_fn(|i| {
            let a = i as f32 * std::f32::consts::FRAC_PI_3;
            at + Vec3::new(a.cos() * r, a.sin() * r, z)
        })
    };
    let (lo, hi) = (ring(r, 0.0), ring(r * 0.62, r * 0.55));
    for i in 0..6 {
        let j = (i + 1) % 6;
        depot::quad(s, Surface::Steel, [lo[i], lo[j], hi[j], hi[i]], STUD, false);
    }
    for q in [[hi[0], hi[1], hi[2], hi[3]], [hi[0], hi[3], hi[4], hi[5]]] {
        depot::quad(s, Surface::Steel, q, STUD, false);
    }
}

/// An upright hinge pin, `r` across from `at`, `h` tall.
fn pin(s: &mut Kit, at: Vec3, r: f32, h: f32) {
    let p = |i: usize, y: f32| {
        let a = i as f32 * std::f32::consts::FRAC_PI_4;
        at + Vec3::new(a.sin() * r, y, a.cos() * r)
    };
    for i in 0..8 {
        let q = [p(i, 0.0), p(i + 1, 0.0), p(i + 1, h), p(i, h)];
        depot::quad(s, Surface::Steel, q, STRAP, false);
    }
    for i in [0, 2, 4] {
        let q = [p(i, h), p(i + 1, h), p(i + 2, h), p(i + 3, h)];
        depot::quad(s, Surface::Steel, q, STRAP, false);
    }
}

/// `n + 1` studs from `a` to `b`.
fn studs(s: &mut Kit, a: Vec3, b: Vec3, n: usize, r: f32) {
    for i in 0..=n {
        stud(s, a.lerp(b, i as f32 / n as f32), r);
    }
}

/// What stays put: the steel frame bolted round the doorway and the hinges'
/// pins, and a gilt line round the capstone, as the ziggurat's terraces wear.
fn frame_meshes() -> Vec<(Surface, Mesh)> {
    let mut s = depot::kit();
    let (face, cap) = (HZ - SHAFT_IN_M + 0.035, HZ + 0.02);
    let (inner, outer) = (LEAF_W, LEAF_W + 0.14);
    for side in [-1.0f32, 1.0] {
        let b = [
            (side * inner).min(side * outer),
            SILL_M,
            face - 0.05,
            (side * inner).max(side * outer),
            HEAD_M,
            face,
        ];
        depot::cuboid(&mut s, b, Surface::Steel, STRAP);
        let x = side * (inner + outer) * 0.5;
        studs(
            &mut s,
            Vec3::new(x, SILL_M + 0.12, face),
            Vec3::new(x, HEAD_M - 0.12, face),
            9,
            0.022,
        );
        for y in HINGES {
            let at = Vec3::new(side * (LEAF_W - 0.02), y - 0.13, HINGE_Z + LEAF_T + 0.03);
            pin(&mut s, at, 0.034, 0.26);
        }
    }
    let b = [-outer, HEAD_M, cap - 0.05, outer, HEAD_M + 0.14, cap];
    depot::cuboid(&mut s, b, Surface::Steel, STRAP);
    let y = HEAD_M + 0.07;
    studs(
        &mut s,
        Vec3::new(-outer + 0.07, y, cap),
        Vec3::new(outer - 0.07, y, cap),
        8,
        0.022,
    );
    let (gx, gz) = (HX + 0.006, HZ + 0.006);
    let b = [-gx, TOP - 0.095, -gz, gx, TOP - 0.055, gz];
    depot::cuboid(&mut s, b, Surface::Gilt, [1.0; 3]);
    depot::finish(s)
}

/// One leaf about its own pivot (x the way it reaches from the hinge, y the
/// block's own): a plate in a raised border with a rail across it, straps
/// from the hinges, studs, and the gilt edge that meets its twin's.
pub fn leaf_meshes(side: f32) -> Vec<(Surface, Mesh)> {
    let mut s = depot::kit();
    // The −X leaf reaches toward +X.
    let to = -side;
    let slab = |x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32| {
        let (a, b) = (to * x0, to * x1);
        [a.min(b), y0, z0, a.max(b), y1, z1]
    };
    let at = |x: f32, y: f32, z: f32| Vec3::new(to * x, y, z);
    let (lo, hi) = (SILL_M + 0.006, HEAD_M - 0.006);
    let (edge, border) = (LEAF_W - 0.022, 0.12);
    let steel = |s: &mut Kit, b, tint| depot::cuboid(s, b, Surface::Steel, tint);
    let plate = LEAF_T - 0.03;
    steel(
        &mut s,
        slab(0.004, lo, -LEAF_T, edge, hi, plate),
        PLATE.map(|c| c * 0.8),
    );
    let (mid0, mid1) = (HINGES[1] - 0.08, HINGES[1] + 0.08);
    for b in [
        slab(0.004, lo, plate, border, hi, LEAF_T),
        slab(edge - border, lo, plate, edge, hi, LEAF_T),
        slab(border, lo, plate, edge - border, lo + border, LEAF_T),
        slab(border, hi - border, plate, edge - border, hi, LEAF_T),
        slab(border, mid0, plate, edge - border, mid1, LEAF_T),
    ] {
        steel(&mut s, b, PLATE);
    }
    let half = border * 0.5;
    for x in [half, edge - half] {
        let (a, b) = (at(x, lo + half, LEAF_T), at(x, hi - half, LEAF_T));
        studs(&mut s, a, b, 11, 0.018);
    }
    for y in [lo + half, hi - half] {
        let (a, b) = (at(0.26, y, LEAF_T), at(edge - 0.26, y, LEAF_T));
        studs(&mut s, a, b, 2, 0.018);
    }
    for y in HINGES {
        let z = LEAF_T + 0.014;
        steel(
            &mut s,
            slab(0.01, y - 0.05, LEAF_T, STRAP_LEN_M, y + 0.05, z),
            STRAP,
        );
        studs(
            &mut s,
            at(0.12, y, z),
            at(STRAP_LEN_M - 0.07, y, z),
            2,
            0.02,
        );
    }
    depot::cuboid(
        &mut s,
        slab(edge, lo, -LEAF_T, LEAF_W - 0.002, hi, LEAF_T + 0.004),
        Surface::Gilt,
        [1.0; 3],
    );
    depot::finish(s)
}

/// The recess behind the leaves: five faces looking inward.
fn recess_mesh() -> Mesh {
    let mut s = depot::kit();
    let (x, z0, z1) = (LEAF_W - 0.002, BACK_Z + 0.002, HINGE_Z - LEAF_T);
    let (y0, y1) = (SILL_M + 0.002, HEAD_M - 0.002);
    let v = Vec3::new;
    for q in [
        [v(-x, y0, z0), v(x, y0, z0), v(x, y1, z0), v(-x, y1, z0)],
        [v(-x, y0, z1), v(-x, y0, z0), v(-x, y1, z0), v(-x, y1, z1)],
        [v(x, y0, z0), v(x, y0, z1), v(x, y1, z1), v(x, y1, z0)],
        [v(-x, y0, z1), v(x, y0, z1), v(x, y0, z0), v(-x, y0, z0)],
        [v(-x, y1, z0), v(x, y1, z0), v(x, y1, z1), v(-x, y1, z1)],
    ] {
        depot::quad(&mut s, Surface::Obsidian, q, [1.0; 3], false);
    }
    one(s)
}

/// Where a leaf stands `open` of the way (0 shut, 1 swung in).
pub fn leaf_at(side: f32, open: f32) -> Transform {
    // The last of the swing slower than the first: it comes to rest.
    let u = open.clamp(0.0, 1.0);
    let ease = u * u * (3.0 - 2.0 * u);
    Transform::from_xyz(side * LEAF_W, 0.0, HINGE_Z)
        .with_rotation(Quat::from_rotation_y(-side * OPEN_RAD * ease))
}

/// The door's meshes and materials, built when the first vault streams in.
pub struct VaultKit {
    stone: Dressed,
    frame: Vec<(Handle<Mesh>, Dressed)>,
    /// The −X leaf's, then the +X one's.
    leaves: [Vec<(Handle<Mesh>, Dressed)>; 2],
    recess: (Handle<Mesh>, Handle<StandardMaterial>),
}

impl VaultKit {
    fn new(
        server: &AssetServer,
        meshes: &mut Assets<Mesh>,
        plain: &mut Assets<StandardMaterial>,
        weathered: &mut Assets<MonumentMaterial>,
    ) -> Self {
        let mut dressed =
            |s: Surface| weathering::dress(s, depot::material(s, server), plain, weathered);
        let (stone, gilt) = (dressed(Surface::Obsidian), dressed(Surface::Gilt));
        // Kept steel: no rust, and nobody's sheet metal. The concrete's
        // scuffs stand in for a plate's.
        let steel = Dressed::Plain(plain.add(StandardMaterial {
            base_color_texture: None,
            base_color: Color::WHITE,
            metallic: 1.0,
            perceptual_roughness: 0.72,
            emissive: LinearRgba::BLACK,
            ..depot::material(Surface::Concrete, server)
        }));
        let mut own = |parts: Vec<(Surface, Mesh)>| -> Vec<(Handle<Mesh>, Dressed)> {
            parts
                .into_iter()
                .map(|(s, m)| {
                    let mat = if s == Surface::Gilt { &gilt } else { &steel };
                    (meshes.add(m), mat.clone())
                })
                .collect()
        };
        let frame = own(frame_meshes());
        let leaves = [own(leaf_meshes(-1.0)), own(leaf_meshes(1.0))];
        VaultKit {
            stone,
            frame,
            leaves,
            recess: (
                meshes.add(recess_mesh()),
                plain.add(StandardMaterial {
                    base_color: Color::linear_rgb(0.004, 0.004, 0.006),
                    perceptual_roughness: 1.0,
                    reflectance: 0.0,
                    ..default()
                }),
            ),
        }
    }
}

/// Dress each block as it streams in, and hang its door.
pub fn fit(
    mut commands: Commands,
    mut kit: Local<Option<VaultKit>>,
    server: Res<AssetServer>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut plain: ResMut<Assets<StandardMaterial>>,
    mut weathered: ResMut<Assets<MonumentMaterial>>,
    added: Query<Entity, Added<VaultBody>>,
) {
    for body in &added {
        let kit = kit
            .get_or_insert_with(|| VaultKit::new(&server, &mut meshes, &mut plain, &mut weathered));
        let mut e = commands.entity(body);
        e.remove::<MeshMaterial3d<StandardMaterial>>();
        kit.stone.insert(&mut e);
        // A shot at the door marks the door, not the wall behind it.
        let skin = super::skin::Skin { tree: false };
        for (mesh, mat) in &kit.frame {
            mat.insert(&mut commands.spawn((ChildOf(body), Mesh3d(mesh.clone()), skin)));
        }
        commands.spawn((
            ChildOf(body),
            Mesh3d(kit.recess.0.clone()),
            MeshMaterial3d(kit.recess.1.clone()),
        ));
        for (side, parts) in [-1.0f32, 1.0].into_iter().zip(&kit.leaves) {
            let leaf = commands
                .spawn((
                    ChildOf(body),
                    VaultLeaf { side, open: None },
                    leaf_at(side, 0.0),
                    Visibility::default(),
                ))
                .id();
            for (mesh, mat) in parts {
                mat.insert(&mut commands.spawn((ChildOf(leaf), Mesh3d(mesh.clone()), skin)));
            }
        }
    }
}

/// The ball every mark on the block or its door is inside, for a block
/// standing at `t`: its middle and its corner, and a little for the mark.
fn marked(t: &Transform) -> (Vec3, f32) {
    let half = Vec3::new(HX, TOP * 0.5, HZ);
    let at = t.translation + Vec3::Y * half.y * t.scale.y;
    (at, (half.length() + 0.05) * t.scale.y)
}

/// An emptied vault takes the marks on it along. `props::harvest` clears
/// round a crate's middle, which is this one's sill.
#[allow(clippy::type_complexity)]
pub fn forget_emptied(
    gone: Query<(&Fellable, &Transform), (With<VaultBody>, Changed<Fellable>)>,
    marks: Option<ResMut<Marks>>,
) {
    let Some(mut marks) = marks else { return };
    for (_, t) in gone.iter().filter(|(f, _)| f.felled) {
        let (at, r) = marked(t);
        marks.forget_later(at, r);
    }
}

/// Swing the leaves with the Gate. One that streams in finds them where they
/// already stand.
pub fn swing(
    net: NonSend<super::Net>,
    time: Res<Time>,
    leaves: Query<(&mut VaultLeaf, &ChildOf, &mut Transform), Without<VaultBody>>,
    bodies: Query<&Transform, With<VaultBody>>,
    mut marks: Option<ResMut<Marks>>,
) {
    let arc = &net.session.core.arc;
    if !arc.synced() {
        return;
    }
    let to = if arc.gate_open() { 1.0 } else { 0.0 };
    swing_to(to, time.delta_secs(), leaves, bodies, &mut |at, r| {
        if let Some(m) = marks.as_deref_mut() {
            m.forget_later(at, r);
        }
    });
}

/// [`swing`] with no session: `dt` seconds toward `to`. `forget` is told
/// where marks go as a leaf leaves its place and as it comes to rest, or
/// they would hang in the doorway.
fn swing_to(
    to: f32,
    dt: f32,
    mut leaves: Query<(&mut VaultLeaf, &ChildOf, &mut Transform), Without<VaultBody>>,
    bodies: Query<&Transform, With<VaultBody>>,
    forget: &mut dyn FnMut(Vec3, f32),
) {
    let step = dt / OPEN_S;
    for (mut leaf, body, mut t) in &mut leaves {
        let was = leaf.open;
        let open = match leaf.open {
            None => to,
            Some(o) if o == to => continue,
            Some(o) if o < to => (o + step).min(to),
            Some(o) => (o - step).max(to),
        };
        if was.is_some_and(|o| o.fract() == 0.0 || open == to) {
            if let Ok(body) = bodies.get(body.parent()) {
                let (at, r) = marked(body);
                forget(at, r);
            }
        }
        leaf.open = Some(open);
        *t = leaf_at(leaf.side, open);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::mesh::VertexAttributeValues;

    fn verts(m: &Mesh) -> Vec<Vec3> {
        match m.attribute(Mesh::ATTRIBUTE_POSITION) {
            Some(VertexAttributeValues::Float32x3(p)) => {
                p.iter().map(|v| Vec3::from_array(*v)).collect()
            }
            _ => panic!("no positions"),
        }
    }

    /// Shut, the two leaves fill the doorway to a hair and meet at the seam;
    /// open, and at every point between, no part of either leaves the block
    /// the sim collides or goes through the recess's back, and the doorway
    /// stands clear.
    #[test]
    fn the_leaves_fill_the_doorway_and_swing_inside_the_block() {
        let leaves = [-1.0f32, 1.0].map(|side| {
            let v: Vec<Vec3> = leaf_meshes(side)
                .iter()
                .flat_map(|(_, m)| verts(m))
                .collect();
            (side, v)
        });
        let at = |open: f32| -> Vec<Vec<Vec3>> {
            leaves
                .iter()
                .map(|(side, v)| {
                    let t = leaf_at(*side, open);
                    v.iter().map(|p| t.transform_point(*p)).collect()
                })
                .collect()
        };
        let shut = at(0.0);
        for (v, side) in shut.iter().zip([-1.0f32, 1.0]) {
            let reach = |f: fn(&Vec3) -> f32| {
                v.iter()
                    .map(f)
                    .fold((f32::MAX, f32::MIN), |a, x| (a.0.min(x), a.1.max(x)))
            };
            let (x0, x1) = reach(|p| p.x);
            let (seam, hinge) = if side < 0.0 { (x1, x0) } else { (x0, x1) };
            assert!(seam.abs() < 0.01, "the seam stands {seam} open");
            assert!((hinge - side * LEAF_W).abs() < 0.01, "hinge at {hinge}");
            let (y0, y1) = reach(|p| p.y);
            assert!(y0 - SILL_M < 0.01 && HEAD_M - y1 < 0.01, "{y0}..{y1}");
        }
        for k in 0..=20 {
            for v in at(k as f32 / 20.0) {
                for p in v {
                    assert!(p.x.abs() < HX && p.z < HZ && p.z > BACK_Z, "{p} at {k}");
                }
            }
        }
        for p in at(1.0).concat() {
            assert!(p.x.abs() > LEAF_W * 0.7, "{p} stands in the open doorway");
        }
    }

    const STANDS: Vec3 = Vec3::new(40.0, 12.0, -7.0);

    /// A block at [`STANDS`] with its leaves shut, and a mark at each corner
    /// and on the door face by the lintel, with one well clear of it.
    fn marked_vault() -> (App, Entity) {
        use crate::render::decal::Kind;
        use crate::render::impact::Matter;
        let mut app = App::new();
        let mut marks = Marks::default();
        let on = [
            Vec3::new(0.8, 2.3, 0.5),
            Vec3::new(-HX, 0.0, HZ),
            Vec3::new(HX, TOP, -HZ),
            Vec3::new(3.0, 1.4, 0.0),
        ];
        for at in on {
            marks.place(
                STANDS + at,
                Vec3::Z,
                Kind::HoleStone,
                0.1,
                Matter::Stone,
                0.0,
            );
        }
        app.insert_resource(marks);
        let body = app
            .world_mut()
            .spawn((
                VaultBody,
                Transform::from_translation(STANDS),
                Visibility::default(),
                Fellable {
                    key: 7,
                    variant: 0,
                    base_y: STANDS.y,
                    yaw: 0.0,
                    part: crate::render::props::FellPart::Emptied,
                    felled: false,
                    grubbed: false,
                },
            ))
            .id();
        for side in [-1.0f32, 1.0] {
            let open = Some(0.0);
            app.world_mut()
                .spawn((ChildOf(body), VaultLeaf { side, open }, leaf_at(side, 0.0)));
        }
        (app, body)
    }

    /// The marks left once this frame's clears have run.
    fn left(app: &mut App) -> usize {
        let mut m = app.world_mut().resource_mut::<Marks>();
        m.forget_pending();
        m.live()
    }

    #[test]
    fn an_emptied_vault_takes_every_mark_on_it() {
        let (mut app, body) = marked_vault();
        app.add_systems(Update, forget_emptied);
        app.update();
        assert_eq!(left(&mut app), 4, "a full vault keeps its marks");
        app.world_mut().get_mut::<Fellable>(body).unwrap().felled = true;
        app.update();
        assert_eq!(left(&mut app), 1, "only the mark off the block stays");
    }

    #[test]
    fn a_leaf_takes_its_marks_as_it_swings() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut app, _) = marked_vault();
        let step = |app: &mut App, to: f32, dt: f32| {
            app.world_mut()
                .run_system_once(
                    move |leaves: Query<_, _>, bodies: Query<_, _>, mut m: ResMut<Marks>| {
                        swing_to(to, dt, leaves, bodies, &mut |at, r| m.forget_later(at, r));
                    },
                )
                .unwrap();
        };
        step(&mut app, 0.0, 0.1);
        assert_eq!(left(&mut app), 4, "a shut door keeps its marks");
        step(&mut app, 1.0, 0.1);
        assert_eq!(left(&mut app), 1, "the door moved off its marks");
    }
}
