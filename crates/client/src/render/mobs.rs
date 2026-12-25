//! Animals — the client half (`sim-core/src/mob.rs`).
//!
//! Structurally this is `bodies.rs` with a different mesh, and the split is
//! the point rather than duplication: both read the **same** interpolator,
//! because on the wire an animal is the same class-D record a player is
//! (`protocol` v29). What separates them is one bit of the entity id
//! (`limits::MOB_ID_TAG`), so each streamer takes the half it draws and
//! neither has to know the other exists.
//!
//! Nothing here decides anything (`CLAUDE.md`: Bevy draws, it does not
//! decide). The pig's heading, position, gait and life are all sim state
//! arriving on snapshots; this file owns a mesh, a material, and a
//! transform.
//!
//! **The origin is the feet.** `bodies.rs` records what the alternative
//! costs — the rig's own predecessor added 0.9 m to centre a capsule and
//! floated every player a metre off the ground — so the massing below is
//! authored with its hooves at y = 0 and `tests/mob_mesh.rs` fails if that
//! ever stops being true.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use super::props::{boxes_mesh_with, linear};
use super::Net;
use sim_core::mob;

/// Wire yaw is `0..65536` over a full turn; the sim's convention is yaw 0
/// facing +Z increasing toward +X. Same conversion `bodies.rs` does, and
/// the two must agree or a pig walks sideways.
fn wire_yaw_to_radians(q: f32) -> f32 {
    q * (std::f32::consts::TAU / 65536.0)
}

/// The pig, as a box massing, facing **+Z** — the sim's yaw-0 direction, so
/// the animal walks nose-first rather than shoulder-first.
///
/// Measured against the real thing rather than eyeballed, because there is a
/// number downstream that cares: 0.78 m at the shoulder and 1.5 m nose to
/// tail is a wild boar, and it is comfortably under `movement::STEP_UP +
/// EYE_HEIGHT` — a player looks *down* at this, which is most of why it
/// reads as an animal and not as a crouching person.
///
/// `(centre, half-extent, hex)`, hooves at y = 0. **The legs are not here**:
/// they swing, so they are a separate mesh hung as child transforms
/// ([`PIG_LEG`], [`LEG_ANCHORS`]) — [`pig_mesh`] assembles the whole animal
/// at rest for the gate to measure.
const PIG_BODY: &[([f32; 3], [f32; 3], u32)] = &[
    // Barrel body — the silhouette. Everything else hangs off it.
    ([0.0, 0.52, 0.0], [0.25, 0.22, 0.52], 0x6b5a4a),
    // Shoulders, higher than the rump: a boar's line runs downhill to the
    // tail and that wedge is the shape people recognise at distance.
    ([0.0, 0.60, -0.18], [0.26, 0.17, 0.24], 0x60513f),
    ([0.0, 0.52, 0.62], [0.17, 0.17, 0.16], 0x60513f),
    ([0.0, 0.45, 0.82], [0.085, 0.08, 0.06], 0x8a6f63),
    ([-0.12, 0.70, 0.56], [0.055, 0.06, 0.025], 0x5a4b3b),
    ([0.12, 0.70, 0.56], [0.055, 0.06, 0.025], 0x5a4b3b),
    ([0.0, 0.66, -0.55], [0.035, 0.035, 0.05], 0x5a4b3b),
];

/// One leg, authored with its **hip at the local origin** so a swing is a
/// plain rotation about x at the anchor. It hangs to y = −0.32, and each
/// anchor in [`LEG_ANCHORS`] sits at y = 0.32, so a resting leg's foot is at
/// exactly y = 0 — the same box the massing carried before the legs moved.
const PIG_LEG: &[([f32; 3], [f32; 3], u32)] = &[([0.0, -0.16, 0.0], [0.06, 0.16, 0.06], 0x4f4335)];

/// Where each leg hangs from (body space), and its place in the stride —
/// **diagonal pairs in phase**, which is a trot: front-left steps with
/// rear-right, front-right with rear-left, π apart. The reference animal is
/// a boar and a boar trots; a pace (lateral pairs) is the gait that reads as
/// a camel.
pub const LEG_ANCHORS: [([f32; 3], f32); 4] = [
    ([-0.16, 0.32, 0.34], 0.0),                   // front-left
    ([0.16, 0.32, 0.34], std::f32::consts::PI),   // front-right
    ([-0.16, 0.32, -0.34], std::f32::consts::PI), // rear-left
    ([0.16, 0.32, -0.34], 0.0),                   // rear-right
];

/// How far a leg swings from vertical at full gait, radians (`DECISIONS.md`
/// §open, "pig gait v0"). Kept under 90° by the gate: past horizontal the
/// foot would rise above its own hip, which is a cartwheel, not a stride —
/// and because the swing only ever *raises* a foot off its resting contact
/// (`hip − len·cos` ≥ 0 for any angle under π/2), no amplitude this constant
/// can hold ever pushes a hoof through the ground.
///
/// 0.75 rather than the opening 0.6: with the stride now planted
/// ([`stride_cycle_m`]) a short leg's stride is its swing, and at 0.6 a
/// fleeing pig had to pedal at five strides a second to cover its ground.
pub const PIG_LEG_SWING_RAD: f32 = 0.75;

/// Metres of ground one full stride covers at this speed — what the phase
/// integrates distance against, so a hoof in stance stays where it landed.
///
/// A leg of length `hip` swinging `±amp` sweeps its foot `2·hip·sin(amp)`
/// back across the ground while its diagonal pair swings forward, and the two
/// pairs take turns, so a whole cycle is twice that. It was a flat 1.0 m,
/// which at full flight slid every hoof by a quarter of its stride and at a
/// walk — a shallow swing, the same metre — by two thirds of it.
///
/// The amplitude grows with the square root of speed rather than linearly,
/// so a slow animal takes shorter AND slower steps the way a real one does,
/// instead of a tiny swing at a frantic rate. Floored, so a standing animal
/// is not dividing by nothing.
pub fn stride_cycle_m(hip: f32, speed_mps: f32, full_mps: f32) -> f32 {
    (4.0 * hip * leg_amp_rad(speed_mps, full_mps).sin()).max(0.05)
}

/// The swing amplitude at this speed, radians: full at the flight gait, the
/// square root of the fraction below it.
pub fn leg_amp_rad(speed_mps: f32, full_mps: f32) -> f32 {
    PIG_LEG_SWING_RAD * (speed_mps / full_mps).clamp(0.0, 1.0).sqrt()
}

/// How far the body drops while its legs are out of vertical, as a fraction
/// of the drop that keeps every hoof on the ground (`hip·(1 − cos swing)`).
/// All of it pins the feet but bounces the body twice a stride; half reads as
/// weight without the jitter, and the feet still never go under.
pub const LEG_BOB: f32 = 0.5;

/// How fast a drawn animal turns to its heading, 1/s. The sim turns an
/// animal on a tick; easing the drawn heading takes the snap out of it, and
/// nothing tests an animal's facing.
pub const MOB_TURN_EASE: f32 = 10.0;

/// The speed at which the swing reaches full amplitude, m/s — the animal's
/// own flight gait (`flee_pct` 100 of the player's 5.5 m/s sprint, the
/// `mobs.toml` arithmetic `tests/content.rs` gates). Slower is a shallower
/// swing, linearly, so a grazing shuffle does not goose-step.
pub const PIG_LEG_FULL_MPS: f32 = 5.5;

/// Nose-to-tail length and shoulder height the massing above claims. The
/// gate reads these off the mesh rather than trusting them.
pub const PIG_LEN_M: f32 = 1.5;
pub const PIG_H_M: f32 = 0.78;

/// The wolf, as a box massing, facing **+Z** (predator v0).
///
/// Same construction as the pig above and deliberately so — this file's job
/// is to draw the roster, not to invent a second way of drawing. What
/// changes is the proportions, and they are the whole tell at the distance
/// the animal is first seen: **leaner, longer-legged, and the high point is
/// the shoulder**, where the pig's line runs downhill to the tail. 1.6 m
/// nose to tail and 0.85 m at the shoulder is a grey wolf, and it is still
/// well under `EYE_HEIGHT` — a player looks down at this too, which matters
/// more here than for the pig, because a silhouette at eye level reads as a
/// person and this one is going to be running at you.
///
/// The ears are the cheapest legible difference and they are why they are
/// here: two pricked cards on the skull. A boar's head has none, and at
/// 20 m the ear line is what separates the two silhouettes before the gait
/// does.
const WOLF_BODY: &[([f32; 3], [f32; 3], u32)] = &[
    // Chest and barrel — leaner than the pig's, which is most of the read.
    ([0.0, 0.62, -0.02], [0.19, 0.19, 0.42], 0x6a6258),
    // The withers: a wolf's highest point, and the reverse of the boar's
    // downhill line.
    ([0.0, 0.70, 0.16], [0.20, 0.15, 0.20], 0x5f584e),
    // Neck, carried forward rather than up.
    ([0.0, 0.62, 0.46], [0.13, 0.13, 0.16], 0x6a6258),
    ([0.0, 0.56, 0.66], [0.105, 0.105, 0.14], 0x746a5e),
    // Muzzle — long and narrow where the pig's is a blunt snout disc.
    ([0.0, 0.52, 0.80], [0.06, 0.065, 0.10], 0x8a7b6b),
    ([-0.075, 0.70, 0.62], [0.035, 0.055, 0.02], 0x5a5148),
    ([0.075, 0.70, 0.62], [0.035, 0.055, 0.02], 0x5a5148),
    ([0.0, 0.62, -0.42], [0.185, 0.175, 0.16], 0x5f584e),
    // Tail carried low and straight.
    ([0.0, 0.50, -0.60], [0.05, 0.05, 0.13], 0x554e46),
];

/// One wolf leg — longer and thinner than the pig's, hip at the local
/// origin on the same convention, hanging to y = −0.40.
const WOLF_LEG: &[([f32; 3], [f32; 3], u32)] =
    &[([0.0, -0.20, 0.0], [0.055, 0.20, 0.055], 0x4e483f)];

/// The wolf's four hips. Diagonal pairs in phase, exactly as the pig's —
/// a wolf trots too, and a species that paced would read as a camel here
/// for the same reason it would there. The stance is longer front-to-back
/// and narrower across, which is the other half of the leaner silhouette.
pub const WOLF_LEG_ANCHORS: [([f32; 3], f32); 4] = [
    ([-0.14, 0.40, 0.34], 0.0),
    ([0.14, 0.40, 0.34], std::f32::consts::PI),
    ([-0.14, 0.40, -0.40], std::f32::consts::PI),
    ([0.14, 0.40, -0.40], 0.0),
];

/// The wolf's flight gait: `flee_pct` 120 of the player's 5.5 m/s sprint.
/// Higher than the pig's 5.5, so at the same ground speed a wolf's legs
/// swing *shallower* — which is right, because it is the animal for whom
/// that speed is closer to a lope than a bolt.
pub const WOLF_LEG_FULL_MPS: f32 = 6.6;

/// What the wolf massing claims, read off the mesh by the gate.
pub const WOLF_LEN_M: f32 = 1.6;
pub const WOLF_H_M: f32 = 0.85;

/// The stag (Rust's deer), as a box massing facing **+Z**: long-legged,
/// the head carried high on the neck. 1.6 m nose to tail and 1.3 m to the
/// top of the head; the antlers are the model's alone and stand above the
/// hit volume, as a rack does.
const STAG_BODY: &[([f32; 3], [f32; 3], u32)] = &[
    // Barrel.
    ([0.0, 0.88, 0.0], [0.17, 0.18, 0.45], 0x8a6a48),
    // Chest and withers.
    ([0.0, 0.95, 0.25], [0.18, 0.17, 0.20], 0x7d5f40),
    // Rump.
    ([0.0, 0.92, -0.45], [0.17, 0.16, 0.20], 0x7d5f40),
    // Neck, head and muzzle.
    ([0.0, 1.08, 0.50], [0.08, 0.16, 0.10], 0x8a6a48),
    ([0.0, 1.22, 0.70], [0.07, 0.08, 0.12], 0x8a6a48),
    ([0.0, 1.16, 0.86], [0.045, 0.045, 0.05], 0x5a4632),
    // Tail.
    ([0.0, 0.94, -0.66], [0.04, 0.07, 0.03], 0xd8ccb4),
];

/// One stag leg, hip at the origin, hanging to y = −0.72.
const STAG_LEG: &[([f32; 3], [f32; 3], u32)] =
    &[([0.0, -0.36, 0.0], [0.045, 0.36, 0.045], 0x6e543a)];

/// The stag's four hips, diagonal pairs in phase like the others.
pub const STAG_LEG_ANCHORS: [([f32; 3], f32); 4] = [
    ([-0.13, 0.72, 0.36], 0.0),
    ([0.13, 0.72, 0.36], std::f32::consts::PI),
    ([-0.13, 0.72, -0.38], std::f32::consts::PI),
    ([0.13, 0.72, -0.38], 0.0),
];

/// The stag's flight gait: `flee_pct` 85 of the player's 5.5 m/s sprint.
pub const STAG_LEG_FULL_MPS: f32 = 4.675;

/// What the stag massing claims, read off the mesh by the gate.
pub const STAG_LEN_M: f32 = 1.6;
pub const STAG_H_M: f32 = 1.3;

/// One species' meshes. Body and leg are separate because the legs move and
/// the body does not.
pub struct SpeciesAssets {
    pub body: Handle<Mesh>,
    pub leg: Handle<Mesh>,
    pub anchors: [([f32; 3], f32); 4],
    /// The species' baked hide, from its body model. The leg model is baked
    /// onto its own atlas, so it carries its own.
    pub material: Handle<StandardMaterial>,
    pub leg_material: Handle<StandardMaterial>,
}

/// The models `ci/prop_kit.py` builds for the roster (`ci/prop_recipes.py`),
/// authored in this file's frame: +Z forward, feet at 0, a leg's hip at its
/// origin. The box tables above stay the arithmetic truth the gates measure
/// (size, facing, hips, the hit cylinder); the models are drawn to them.
pub const PIG_BODY_GLB: &str = "models/mob/pig_body.glb";
pub const PIG_LEG_GLB: &str = "models/mob/pig_leg.glb";
pub const WOLF_BODY_GLB: &str = "models/mob/wolf_body.glb";
pub const WOLF_LEG_GLB: &str = "models/mob/wolf_leg.glb";
pub const STAG_BODY_GLB: &str = "models/mob/stag_body.glb";
pub const STAG_LEG_GLB: &str = "models/mob/stag_leg.glb";
/// Killed animals lying on their side, indexed by species. A stray and a
/// lurcher lie as the wolf they are drawn as, a carrier as the stag, a
/// warden as the pig.
pub const CARCASS_GLB: [&str; mob::MOB_KINDS] = [
    "models/mob/pig_carcass.glb",
    "models/mob/wolf_carcass.glb",
    "models/mob/stag_carcass.glb",
    "models/mob/wolf_carcass.glb",
    "models/mob/stag_carcass.glb",
    "models/mob/wolf_carcass.glb",
    "models/mob/pig_carcass.glb",
];
/// Every model this file loads — what `tests/packed_maps.rs` censuses.
pub const MOB_GLBS: [&str; 9] = [
    PIG_BODY_GLB,
    PIG_LEG_GLB,
    WOLF_BODY_GLB,
    WOLF_LEG_GLB,
    STAG_BODY_GLB,
    STAG_LEG_GLB,
    CARCASS_GLB[0],
    CARCASS_GLB[1],
    CARCASS_GLB[2],
];

/// A model's single primitive and its material — `build_kit`'s loading
/// shape, for the same reason (`tests/deploy_assets.rs`).
pub fn model(assets: &AssetServer, path: &'static str) -> (Handle<Mesh>, Handle<StandardMaterial>) {
    (
        assets.load(
            GltfAssetLabel::Primitive {
                mesh: 0,
                primitive: 0,
            }
            .from_asset(path),
        ),
        assets.load(
            GltfAssetLabel::Material {
                index: 0,
                is_scale_inverted: false,
            }
            .from_asset(path),
        ),
    )
}

/// The roster's meshes and materials, loaded once.
///
/// Two species is the roster's whole shape and the resource carries them by
/// name rather than by index, because a `[SpeciesAssets; MOB_KINDS]` would be
/// a table this file has to keep in step with an ordinal in another crate.
#[derive(Resource)]
pub struct HerdAssets {
    pub pig: SpeciesAssets,
    pub wolf: SpeciesAssets,
    pub stag: SpeciesAssets,
}

impl HerdAssets {
    /// The meshes for a roster slot — the client's half of `mob::kind_of`.
    ///
    /// **This is the whole reason the wire carries no species field.** The
    /// sim asks `kind_of` at world construction and the renderer asks it
    /// here, off the slot inside the entity id, so the two sides cannot
    /// disagree about what is on screen without disagreeing about a pure
    /// function. `protocol` v29 rejected a `kind` on `EntityState` on cost;
    /// this is the thing that makes the rejection free rather than a debt.
    pub fn of(&self, slot: usize) -> &SpeciesAssets {
        match mob::kind_of(slot) {
            mob::MOB_WOLF | mob::MOB_STRAY | mob::MOB_LURCHER => &self.wolf,
            mob::MOB_STAG | mob::MOB_CARRIER => &self.stag,
            _ => &self.pig,
        }
    }
}

/// How much bigger than its model's animal a slot's species stands: the
/// warden is a pig and a half and more, everything else its own size, near
/// enough.
fn size_of_slot(slot: usize) -> f32 {
    match mob::kind_of(slot) {
        mob::MOB_WARDEN => super::dwellers::WARDEN_SCALE,
        _ => 1.0,
    }
}

/// The hip height of the species in `slot`, metres — off the same anchor
/// tables its legs hang from.
fn hip_of(slot: usize) -> f32 {
    let hip = match mob::kind_of(slot) {
        mob::MOB_WOLF | mob::MOB_STRAY | mob::MOB_LURCHER => WOLF_LEG_ANCHORS[0].0[1],
        mob::MOB_STAG | mob::MOB_CARRIER => STAG_LEG_ANCHORS[0].0[1],
        _ => LEG_ANCHORS[0].0[1],
    };
    hip * size_of_slot(slot)
}

/// The hind hips' z, metres (negative: behind the middle) — the point a
/// lunge or a howl pitches the body about, so the hind feet stay planted.
fn hind_z_of(slot: usize) -> f32 {
    let anchors = match mob::kind_of(slot) {
        mob::MOB_WOLF | mob::MOB_STRAY | mob::MOB_LURCHER => WOLF_LEG_ANCHORS,
        mob::MOB_STAG | mob::MOB_CARRIER => STAG_LEG_ANCHORS,
        _ => LEG_ANCHORS,
    };
    anchors.iter().map(|a| a.0[2]).fold(0.0, f32::min) * size_of_slot(slot)
}

/// The front and hind feet's z, metres — where the slope under the animal
/// is read ([`ground_tilt`]). The fel models stand on the same stance.
fn feet_z_of(slot: usize) -> [f32; 2] {
    let anchors = match mob::kind_of(slot) {
        mob::MOB_WOLF | mob::MOB_STRAY | mob::MOB_LURCHER => WOLF_LEG_ANCHORS,
        mob::MOB_STAG | mob::MOB_CARRIER => STAG_LEG_ANCHORS,
        _ => LEG_ANCHORS,
    };
    [
        anchors.iter().map(|a| a.0[2]).fold(0.0, f32::max),
        anchors.iter().map(|a| a.0[2]).fold(0.0, f32::min),
    ]
    .map(|z| z * size_of_slot(slot))
}

/// The stride speed at which a slot's species reaches full swing.
pub fn full_mps_of(slot: usize) -> f32 {
    let mps = match mob::kind_of(slot) {
        mob::MOB_WOLF | mob::MOB_STRAY | mob::MOB_LURCHER => WOLF_LEG_FULL_MPS,
        mob::MOB_STAG | mob::MOB_CARRIER => STAG_LEG_FULL_MPS,
        _ => PIG_LEG_FULL_MPS,
    };
    mps * size_of_slot(slot)
}

/// How high above a slot's feet its voice comes from, metres.
///
/// The head, near enough — 0.6 of standing height for both species, which is
/// where a snout is on a four-legged animal carrying its skull forward. It
/// matters at all because the cue is positional: an emitter at the hooves of
/// an animal on a rise is metres from the one the player is looking at, and
/// the panner hears the difference before the eye forgives it.
///
/// Beside [`full_mps_of`] and reading the same `mob::kind_of`, so the three
/// per-species facts the render half needs — meshes, stride, voice height —
/// are one lookup pattern rather than three conventions.
/// Where a blow lands on an animal, metres above its own origin.
///
/// **Read off the shipped mesh table rather than taken as a fraction of the
/// standing height**, which is the `ANIM_RIG_H_M` habit applied to a
/// four-legged body: the first box in each species' table is documented as
/// the barrel — *"the silhouette. Everything else hangs off it"* for the pig,
/// *"chest and barrel"* for the wolf — so its centre IS the flank, and a
/// re-shaped animal moves this with it instead of leaving a constant behind.
///
/// Beside [`voice_h_of`] and [`full_mps_of`], reading the same
/// `mob::kind_of`, so the per-species facts the render half needs stay one
/// lookup pattern. It is deliberately NOT `voice_h_of`: that is the snout,
/// and a snout is where a sound comes from rather than where a hatchet
/// lands.
pub fn flank_h_of(slot: usize) -> f32 {
    let flank = match mob::kind_of(slot) {
        mob::MOB_WOLF | mob::MOB_STRAY | mob::MOB_LURCHER => WOLF_BODY[0].0[1],
        mob::MOB_STAG | mob::MOB_CARRIER => STAG_BODY[0].0[1],
        _ => PIG_BODY[0].0[1],
    };
    flank * size_of_slot(slot)
}

pub fn voice_h_of(slot: usize) -> f32 {
    let stand = match mob::kind_of(slot) {
        mob::MOB_WOLF | mob::MOB_STRAY | mob::MOB_LURCHER => WOLF_H_M,
        mob::MOB_STAG | mob::MOB_CARRIER => STAG_H_M,
        _ => PIG_H_M,
    };
    stand * 0.6 * size_of_slot(slot)
}

/// The whole animal at rest — body plus all four legs at their anchors,
/// assembled from the SAME tables the draw path spawns from, so the gate
/// measures the shipped geometry rather than a copy of it. At rest the swing
/// is zero and every leg transform is a pure translation, which is why this
/// composition and the entity tree are the same shape.
pub fn pig_mesh() -> Mesh {
    let mut parts: Vec<([f32; 3], [f32; 3], u32)> = PIG_BODY.to_vec();
    for (anchor, _) in LEG_ANCHORS {
        for (c, h, hex) in PIG_LEG {
            parts.push((
                [c[0] + anchor[0], c[1] + anchor[1], c[2] + anchor[2]],
                *h,
                *hex,
            ));
        }
    }
    boxes_mesh_with(&parts, linear, 1.0)
}

/// The body alone — what the pig entity itself wears.
pub fn pig_body_mesh() -> Mesh {
    // `linear`, not the mean-1 `tint1` the authored structures use: nothing
    // is behind this material to modulate, so the hex above IS the albedo.
    // One tile per metre is the `Soup` default and means nothing here for the
    // same reason — there is no map to project.
    boxes_mesh_with(PIG_BODY, linear, 1.0)
}

/// One leg, hip at the origin — what each child transform wears.
pub fn pig_leg_mesh() -> Mesh {
    boxes_mesh_with(PIG_LEG, linear, 1.0)
}

/// The whole wolf at rest, assembled from the shipped tables — `pig_mesh`'s
/// contract for the other species, so the gate measures the geometry that
/// draws rather than a copy of it.
pub fn wolf_mesh() -> Mesh {
    let mut parts: Vec<([f32; 3], [f32; 3], u32)> = WOLF_BODY.to_vec();
    for (anchor, _) in WOLF_LEG_ANCHORS {
        for (c, h, hex) in WOLF_LEG {
            parts.push((
                [c[0] + anchor[0], c[1] + anchor[1], c[2] + anchor[2]],
                *h,
                *hex,
            ));
        }
    }
    boxes_mesh_with(&parts, linear, 1.0)
}

/// The wolf's body alone — what the entity itself wears.
pub fn wolf_body_mesh() -> Mesh {
    boxes_mesh_with(WOLF_BODY, linear, 1.0)
}

/// One wolf leg, hip at the origin.
pub fn wolf_leg_mesh() -> Mesh {
    boxes_mesh_with(WOLF_LEG, linear, 1.0)
}

/// The whole stag at rest, assembled from the shipped tables.
pub fn stag_mesh() -> Mesh {
    let mut parts: Vec<([f32; 3], [f32; 3], u32)> = STAG_BODY.to_vec();
    for (anchor, _) in STAG_LEG_ANCHORS {
        for (c, h, hex) in STAG_LEG {
            parts.push((
                [c[0] + anchor[0], c[1] + anchor[1], c[2] + anchor[2]],
                *h,
                *hex,
            ));
        }
    }
    boxes_mesh_with(&parts, linear, 1.0)
}

/// One stag leg, hip at the origin.
pub fn stag_leg_mesh() -> Mesh {
    boxes_mesh_with(STAG_LEG, linear, 1.0)
}

pub fn load(mut commands: Commands, assets: Res<AssetServer>) {
    let species = |body, leg, anchors| {
        let (body, material) = model(&assets, body);
        let (leg, leg_material) = model(&assets, leg);
        SpeciesAssets {
            body,
            leg,
            anchors,
            material,
            leg_material,
        }
    };
    commands.insert_resource(HerdAssets {
        pig: species(PIG_BODY_GLB, PIG_LEG_GLB, LEG_ANCHORS),
        wolf: species(WOLF_BODY_GLB, WOLF_LEG_GLB, WOLF_LEG_ANCHORS),
        stag: species(STAG_BODY_GLB, STAG_LEG_GLB, STAG_LEG_ANCHORS),
    });
}

/// One drawn animal, keyed by its wire id.
struct Live {
    entity: Entity,
    seen: u64,
}

#[derive(Resource, Default)]
pub struct Herd {
    live: HashMap<u32, Live>,
    /// Bumped once per frame; anything the interpolator still holds is
    /// stamped with it and `retain` drops the rest — `bodies.rs`'s
    /// generation stamp, and for its reason: the first cut of that file
    /// allocated a `Vec` per frame and scanned it per body, which is a
    /// per-frame allocation on the client's hot path.
    gen: u64,
}

#[allow(clippy::too_many_arguments)]
pub fn stream(
    mut commands: Commands,
    mut herd: ResMut<Herd>,
    mut q: Query<(&mut Transform, &mut Gait, Option<&super::beasts::Skinned>), With<Animal>>,
    time: Res<Time>,
    assets: Option<Res<HerdAssets>>,
    mut beasts: ResMut<super::beasts::Beasts>,
    net: NonSend<Net>,
    feed: Res<super::feed::Feed>,
    world: Option<Res<super::WorldId>>,
) {
    let Some(assets) = assets else {
        return; // Startup has not run yet.
    };
    let ground = |x: f32, z: f32| match world.as_deref() {
        Some(w) => sim_core::terrain::ground(w.seed, &w.haven, x, z),
        None => f32::NAN,
    };
    let core = &net.session.core;
    let at = core.render_tick();
    // The island's corruption tier, which the next animal out of the fog
    // wears (`beasts.rs`).
    let tier = super::beasts::tier_of(&core.arc);
    let mut rs = client_core::interp::RemoteState::default();

    herd.gen = herd.gen.wrapping_add(1);
    let gen = herd.gen;

    for id in core.interp.ids() {
        // The one line that divides this file from `bodies.rs`.
        let Some(slot) = mob::slot_of_id(id) else {
            continue;
        };
        // The heli rides the roster's last slot and is `heli.rs`'s to draw;
        // the town's sentries ride the four below it and the player turrets
        // the block below those, and both are `sentry.rs`'s.
        if slot == mob::HELI_SLOT
            || sim_core::sentry::is_sentry_slot(slot)
            || sim_core::turret::is_turret_slot(slot)
        {
            continue;
        }
        // Stamped on PRESENCE, not on a successful sample, for the reason
        // `bodies.rs` states at length: `sample` briefly has no bracketing
        // pair when an entity first enters AOI, and despawning across that
        // gap is a flicker that looks like an optimisation.
        let known = herd.live.get_mut(&id).map(|live| {
            live.seen = gen;
            live.entity
        });
        if !core.interp.sample(id, at, &mut rs) {
            continue;
        }
        let pos = Vec3::new(rs.x, rs.y, rs.z);
        let facing = Quat::from_rotation_y(wire_yaw_to_radians(rs.yaw));
        // Turned in the green, it wears the top tier (`Mob::turned`); the
        // first one seen asks for those models.
        if rs.lit && !beasts.want_top {
            beasts.want_top = true;
        }
        let coat = super::guise::Coat::of(mob::kind_of(slot));
        let tier_eff = if coat.is_some() {
            if let Some(sp) = super::beasts::fel_species(slot) {
                beasts.want_plain[sp] = true;
            }
            super::guise::TIER
        } else {
            super::beasts::tier_for(tier, rs.lit)
        };
        let scale = coat.map_or(Vec3::ONE, super::guise::Coat::scale);
        let fel = beasts.scene_for(slot, tier_eff);
        // Drawn in the rigid kit because its fel model had not loaded when it
        // came into view, or in a tier it no longer wears — the island
        // climbed past it, or it turned or came back out of the green: drop
        // it, and it spawns again below wearing its tier now. The sim moved
        // its numbers at the same moment (`mob::FelTier`, `mob::turn`).
        let stale = |q: &Query<_, _>, e| match q.get(e) {
            Ok((_, _, Some(s))) => {
                let s: &super::beasts::Skinned = s;
                s.tier != tier_eff
            }
            Ok((_, _, None)) => true,
            Err(_) => false,
        };
        let known = match known {
            Some(entity) if fel.is_some() && stale(&q, entity) => {
                commands.entity(entity).despawn();
                herd.live.remove(&id);
                None
            }
            k => k,
        };
        match known {
            Some(entity) => {
                if let Ok((mut t, mut gait, skinned)) = q.get_mut(entity) {
                    let skinned = skinned.is_some();
                    let dt = time.delta_secs();
                    gait.observe(pos, dt);
                    gait.settle(rs.sleeping, dt);
                    gait.asleep = rs.sleeping;
                    gait.hostile = rs.crouched;
                    if feed.swings().contains(&id) {
                        gait.bite();
                    }
                    if feed.howls().contains(&id) {
                        gait.howl();
                    }
                    let heading = gait.turn(wire_yaw_to_radians(rs.yaw), dt);
                    // Leaned with the slope it stands on, so its feet meet
                    // the hillside rather than the level through its middle.
                    let to = ground_tilt(ground, pos, heading, gait.feet_z);
                    let lean = gait.lean(to, dt);
                    let yaw = Quat::from_rotation_y(heading) * lean;
                    if skinned {
                        // The clips carry the lunge, the raised head and the
                        // lying down; the root only goes where the sim says
                        // and faces where it turns. `pose` still runs, for
                        // the bite and howl clocks `beasts::drive` reads.
                        let _ = gait.pose(dt);
                        t.translation = pos;
                        t.rotation = yaw * super::dwellers::sway(coat, &gait);
                        continue;
                    }
                    let drop = gait.lie * gait.hip * LIE_DROP + (1.0 - gait.lie) * gait.bob();
                    let pose = gait.pose(dt);
                    // Pitched about the hind hips, so the hind feet stay put
                    // and the front of the animal rises or dips; +X turns +Z
                    // (the nose) down, so a raised nose is a negative turn.
                    let pitch = Quat::from_rotation_x(-pose.pitch);
                    let pivot = Vec3::new(0.0, gait.hip, gait.hind_z);
                    t.translation = pos - Vec3::Y * drop
                        + yaw * (pivot - pitch * pivot)
                        + yaw * Vec3::Z * pose.reach;
                    t.rotation = yaw * pitch;
                }
            }
            None if fel.is_some() => {
                let (species, scene) = fel.expect("guarded");
                let entity = commands
                    .spawn((
                        super::WorldEntity,
                        Animal(id),
                        Gait::new(slot),
                        super::beasts::Skinned {
                            species,
                            tier: tier_eff,
                        },
                        SceneRoot(scene),
                        Transform::from_translation(pos)
                            .with_rotation(facing)
                            .with_scale(scale),
                    ))
                    .id();
                mark(&mut commands, entity, slot);
                herd.live.insert(id, Live { entity, seen: gen });
            }
            None => {
                // Which animal this is, off the slot — the same pure
                // function the sim built the roster with.
                let species = assets.of(slot);
                let entity = commands
                    .spawn((
                        super::WorldEntity,
                        Animal(id),
                        Gait::new(slot),
                        Mesh3d(species.body.clone()),
                        MeshMaterial3d(species.material.clone()),
                        Transform::from_translation(pos)
                            .with_rotation(facing)
                            .with_scale(scale),
                    ))
                    // The legs: child transforms, NOT `WorldEntity` — the
                    // teardown marks roots only and a recursive despawn of
                    // the animal takes them (`render/mod.rs::WorldEntity`).
                    .with_children(|parent| {
                        for (anchor, leg_phase) in species.anchors {
                            parent.spawn((
                                AnimalLeg(leg_phase),
                                Mesh3d(species.leg.clone()),
                                MeshMaterial3d(species.leg_material.clone()),
                                Transform::from_translation(Vec3::from_array(anchor)),
                            ));
                        }
                    })
                    .id();
                mark(&mut commands, entity, slot);
                herd.live.insert(id, Live { entity, seen: gen });
            }
        }
    }

    // Gone from the interpolator: out of AOI, or killed. Both arrive as the
    // server's removal and both mean the same thing to a renderer.
    herd.live.retain(|_, live| {
        if live.seen == gen {
            return true;
        }
        commands.entity(live.entity).despawn();
        false
    });
}

/// Say on the root what an animal drawn from another's model is, for the
/// systems that dress it (`guise.rs`, `stray.rs`, `dwellers.rs`,
/// `carrier.rs`).
fn mark(commands: &mut Commands, entity: Entity, slot: usize) {
    let kind = mob::kind_of(slot);
    let mut e = commands.entity(entity);
    if let Some(coat) = super::guise::Coat::of(kind) {
        e.insert(coat);
    }
    match kind {
        mob::MOB_STRAY => e.insert(super::stray::Stray),
        mob::MOB_CARRIER => e.insert(super::carrier::Carrier),
        mob::MOB_LURCHER => e.insert(super::dwellers::Lurcher),
        mob::MOB_WARDEN => e.insert(super::dwellers::Warden),
        _ => return,
    };
}

/// One drawn animal, carrying its wire id — the roster slot inside it
/// (`mob::slot_of_id`) is what keys the voice's per-animal cadence
/// (`sound::voice`), so the identity has to ride the entity rather than be
/// re-derived from a position.
///
/// Named for what it is rather than for the one species that used to be in
/// the world: a `Pig` component on a wolf is the same class of lie as a
/// wolf wearing the pig's mesh, and both were true of this file until
/// predator v0.
#[derive(Component)]
pub struct Animal(pub u32);

/// One leg, carrying its place in the stride (its entry in its species'
/// anchor table).
#[derive(Component)]
pub struct AnimalLeg(pub f32);

/// The animal's stride, derived — the wire carries no velocity and no gait,
/// so this is `anim::BodyAnim`'s speed derivation (difference the
/// interpolated position, low-pass the result) plus a phase that advances by
/// GROUND COVERED, which is `sound/steps.rs`'s odometer rule: distance gets
/// flight cadence for free and a clock would not. Render state, never sim
/// state — deleting it changes how a pig looks and nothing else.
#[derive(Component)]
pub struct Gait {
    /// Metres per second, horizontal, low-passed.
    pub speed: f32,
    /// Where in the stride cycle this animal is, radians in `[0, TAU)`.
    pub phase: f32,
    /// The speed at which THIS animal's swing reaches full amplitude — its
    /// species' flight gait, taken from the slot at spawn. Carried on the
    /// component rather than looked up in `trot`, because `trot` walks
    /// children and no longer has the slot in hand.
    pub full_mps: f32,
    /// Last interpolated position, for the difference.
    last: Option<Vec3>,
    /// How far lain down, `0` standing to `1` on its belly with its legs
    /// folded — the sim's Sleep state (the wire's `sleeping` on an animal),
    /// eased over [`LIE_S`] so it settles rather than drops.
    pub lie: f32,
    /// Its hip height, metres — how far lying down lowers it, and the length
    /// of the leg the stride is planted against.
    pub hip: f32,
    /// The drawn heading, radians, eased toward the wire's
    /// ([`MOB_TURN_EASE`]). `None` until the first sample.
    pub yaw: Option<f32>,
    /// Seconds left of a bite's lunge ([`BITE_S`]), set by the animal's
    /// `EV_SWING` (the sim's bite).
    pub bite: f32,
    /// Seconds left of a howl's raised head ([`HOWL_S`]), set by `EV_HOWL`.
    pub howl: f32,
    /// The hind hips' z, the pivot of [`Gait::pose`].
    pub hind_z: f32,
    /// The wire's sleeping bit, and its hunt (an animal's `crouched`, v99):
    /// what `audio::voices` reads to keep a sleeper quiet and voice a hunt.
    pub asleep: bool,
    pub hostile: bool,
    /// The drawn lean with the ground under it, radians: `x` the pitch
    /// (positive raises the nose), `y` the roll (positive raises its left,
    /// +X side). Eased toward [`ground_tilt`] at [`TILT_EASE`].
    pub tilt: Vec2,
    /// Its feet's z in body space, front and hind: where [`ground_tilt`]
    /// reads the slope.
    pub feet_z: [f32; 2],
}

/// How long a bite's lunge takes, seconds: in, snap, back.
pub const BITE_S: f32 = 0.45;
/// How far a bite carries the body forward at its peak, in hip heights.
pub const BITE_REACH: f32 = 0.35;
/// How far a bite dips the nose at its peak, radians.
pub const BITE_DIP_RAD: f32 = 0.22;
/// How long a howl holds the head up, seconds.
pub const HOWL_S: f32 = 2.2;
/// How far a howl raises the nose, radians.
pub const HOWL_RAISE_RAD: f32 = 0.42;
/// How far a running animal rocks nose-to-tail with its stride, radians.
pub const RUN_ROCK_RAD: f32 = 0.06;

/// [`Gait::pose`]'s answer: a pitch about the hind hips (positive raises the
/// nose) and a forward shove along the heading, metres.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose {
    pub pitch: f32,
    pub reach: f32,
}

/// Seconds an animal takes to lie down or get up.
pub const LIE_S: f32 = 0.8;

/// How far a folded leg lies from vertical, radians: forward for a
/// foreleg, back for a hind leg, short of flat so no hoof sinks.
pub const LEG_FOLD_RAD: f32 = 1.35;

/// How much of its hip height a lying animal drops: the belly on the
/// ground, the folded legs (which lie at the hip) just clear of it.
pub const LIE_DROP: f32 = 0.8;

/// How far either side of its middle the ground is read for an animal's
/// roll, metres: wider than its feet, so a bump under one hoof does not rock
/// the whole body.
pub const TILT_SIDE_M: f32 = 0.3;
/// The most an animal leans with the ground, radians, nose to tail and side
/// to side. The sim walks nothing up a slope much past 1:1.
pub const TILT_MAX_PITCH_RAD: f32 = 0.6;
pub const TILT_MAX_ROLL_RAD: f32 = 0.35;
/// How fast the drawn lean follows the ground, 1/s.
pub const TILT_EASE: f32 = 8.0;
/// Standing further than this off the terrain, metres, the animal is on
/// something else (a foundation, a rock) and stands level.
pub const TILT_OFF_GROUND_M: f32 = 0.25;

/// The lean that puts an animal's feet on the ground under it: `x` the pitch
/// (positive raises the nose), `y` the roll (positive raises its +X side).
/// `ground` is the terrain height at `(x, z)`, `yaw` the drawn heading and
/// `feet_z` its front and hind feet in body space. The sim stands the animal
/// with its middle on the ground and draws it level, so on a hillside its
/// downhill feet hung in the air and its uphill ones sank.
pub fn ground_tilt(
    ground: impl Fn(f32, f32) -> f32,
    pos: Vec3,
    yaw: f32,
    feet_z: [f32; 2],
) -> Vec2 {
    let (s, c) = yaw.sin_cos();
    let fwd = Vec2::new(s, c);
    let side = Vec2::new(c, -s);
    let at = |d: Vec2| ground(pos.x + d.x, pos.z + d.y);
    let off = (at(Vec2::ZERO) - pos.y).abs();
    if off.is_nan() || off > TILT_OFF_GROUND_M {
        return Vec2::ZERO;
    }
    let [front, hind] = feet_z;
    let pitch = (at(fwd * front) - at(fwd * hind)).atan2(front - hind);
    let roll = (at(side * TILT_SIDE_M) - at(side * -TILT_SIDE_M)).atan2(2.0 * TILT_SIDE_M);
    Vec2::new(
        pitch.clamp(-TILT_MAX_PITCH_RAD, TILT_MAX_PITCH_RAD),
        roll.clamp(-TILT_MAX_ROLL_RAD, TILT_MAX_ROLL_RAD),
    )
}

/// The rotation a lean is drawn with, under the heading: a raised nose is a
/// negative turn about x (+X turns +Z down), a raised left a positive one
/// about z.
pub fn tilt_quat(tilt: Vec2) -> Quat {
    Quat::from_rotation_x(-tilt.x) * Quat::from_rotation_z(tilt.y)
}

impl Gait {
    /// The phase origin is hashed from the roster slot — the snort's own
    /// convention (`sound::voice::hash01`), and for its reason: deterministic
    /// per animal with no OS randomness, so a herd walked into is four
    /// strides in four places rather than a chorus line.
    pub fn new(slot: usize) -> Self {
        Self {
            speed: 0.0,
            phase: crate::sound::voice::hash01(slot as u32, 0) * std::f32::consts::TAU,
            full_mps: full_mps_of(slot),
            last: None,
            lie: 0.0,
            hip: hip_of(slot),
            yaw: None,
            bite: 0.0,
            howl: 0.0,
            hind_z: hind_z_of(slot),
            asleep: false,
            hostile: false,
            tilt: Vec2::ZERO,
            feet_z: feet_z_of(slot),
        }
    }

    /// The sim says this animal bit: lunge.
    pub fn bite(&mut self) {
        self.bite = BITE_S;
    }

    /// The sim says this animal howled: raise the head.
    pub fn howl(&mut self) {
        self.howl = HOWL_S;
    }

    /// Spend `dt` off the bite and howl clocks and answer the frame's pose:
    /// a bite's lunge (forward and nose-down, out and back), a howl's raised
    /// head (eased up, held, eased down), and a run's rock with the stride.
    /// A lying animal holds none of them.
    pub fn pose(&mut self, dt: f32) -> Pose {
        use std::f32::consts::PI;
        self.bite = (self.bite - dt).max(0.0);
        self.howl = (self.howl - dt).max(0.0);
        let lunge = if self.bite > 0.0 {
            (PI * (1.0 - self.bite / BITE_S)).sin()
        } else {
            0.0
        };
        let up = if self.howl > 0.0 {
            let t = HOWL_S - self.howl;
            smooth01(t / 0.35) * smooth01(self.howl / 0.45)
        } else {
            0.0
        };
        let run = ((self.speed - 0.5 * self.full_mps) / (0.5 * self.full_mps)).clamp(0.0, 1.0);
        let rock = RUN_ROCK_RAD * run * (2.0 * self.phase).sin();
        let awake = 1.0 - self.lie;
        Pose {
            pitch: awake * (HOWL_RAISE_RAD * up - BITE_DIP_RAD * lunge + rock),
            reach: awake * BITE_REACH * self.hip * lunge,
        }
    }

    /// Ease the drawn heading toward the wire's, the short way round.
    pub fn turn(&mut self, to: f32, dt: f32) -> f32 {
        use std::f32::consts::{PI, TAU};
        let yaw = match self.yaw {
            None => to,
            Some(y) => {
                let d = (to - y + PI).rem_euclid(TAU) - PI;
                (y + d * (1.0 - (-MOB_TURN_EASE * dt).exp())).rem_euclid(TAU)
            }
        };
        self.yaw = Some(yaw);
        yaw
    }

    /// How far the body sits below its standing height for the stride: the
    /// legs are rigid, so when they are out of vertical the hoofs lift unless
    /// the body comes down ([`LEG_BOB`]).
    pub fn bob(&self) -> f32 {
        let swing = leg_swing_rad(self.phase, 0.0, self.speed, self.full_mps);
        LEG_BOB * self.hip * (1.0 - swing.cos())
    }

    /// Ease the drawn lean toward the ground's.
    pub fn lean(&mut self, to: Vec2, dt: f32) -> Quat {
        self.tilt += (to - self.tilt) * (1.0 - (-TILT_EASE * dt).exp());
        tilt_quat(self.tilt)
    }

    /// Ease toward lying down (`asleep`) or standing, over [`LIE_S`].
    pub fn settle(&mut self, asleep: bool, dt: f32) {
        let to = if asleep { 1.0 } else { 0.0 };
        let step = (dt / LIE_S).max(0.0);
        self.lie = if self.lie < to {
            (self.lie + step).min(to)
        } else {
            (self.lie - step).max(to)
        };
    }

    /// Fold a new interpolated position in.
    pub fn observe(&mut self, pos: Vec3, dt: f32) {
        let Some(last) = self.last.replace(pos) else {
            return; // First sight establishes the origin, strides nowhere.
        };
        if dt <= 0.0 {
            return;
        }
        // Horizontal only, both halves: a pig riding terrain uphill is
        // walking, not climbing, and height gained is not ground covered.
        let step = pos - last;
        let d = Vec2::new(step.x, step.z).length();
        // One-pole low pass on the SPEED, `anim.rs`'s own constant: the raw
        // difference lurches on a late packet, and the amplitude it drives
        // would lurch with it.
        let k = 1.0 - (-12.0 * dt).exp();
        self.speed += (d / dt - self.speed) * k;
        // The phase integrates the distance itself — wrap, never bank, so a
        // hitch that teleported the animal lands mid-cycle instead of buying
        // a flurry of catch-up swings.
        let cycle = stride_cycle_m(self.hip, self.speed, self.full_mps);
        self.phase =
            (self.phase + d / cycle * std::f32::consts::TAU).rem_euclid(std::f32::consts::TAU);
    }
}

/// 0 → 1 smoothstep over `[0, 1]`, clamped.
fn smooth01(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// A leg's swing angle about x, radians. Pure — `tests/mob_mesh.rs` gates
/// the trot's arithmetic through this without a window.
///
/// The sine keys the stride, the leg's own phase offset makes the diagonal
/// pairs agree and the lateral pairs mirror, and the amplitude grows with
/// speed to [`PIG_LEG_SWING_RAD`] at `full_mps` ([`leg_amp_rad`]) — so a
/// standing animal's legs rest at vertical no matter where its phase
/// stopped.
///
/// `full_mps` is the species' flight gait and is a parameter rather than a
/// constant since predator v0: a wolf's 4.675 against a pig's 3.85 means the
/// same ground speed is a shallower swing on the faster animal, which is
/// the arithmetic saying that speed is a lope for one and a bolt for the
/// other. The swing ceiling stays shared — that one is anatomy, not gait.
pub fn leg_swing_rad(phase: f32, leg_phase: f32, speed_mps: f32, full_mps: f32) -> f32 {
    (phase + leg_phase).sin() * leg_amp_rad(speed_mps, full_mps)
}

/// Swing every drawn animal's legs off the gait `stream` just advanced.
/// Runs right after it in the same chain, so the legs read this frame's
/// stride and not the last one's.
pub fn trot(
    herd: Query<(&Gait, &Children), With<Animal>>,
    mut legs: Query<(&AnimalLeg, &mut Transform)>,
) {
    for (gait, children) in herd.iter() {
        for child in children.iter() {
            if let Ok((leg, mut t)) = legs.get_mut(child) {
                let swing = leg_swing_rad(gait.phase, leg.0, gait.speed, gait.full_mps);
                // Lying down folds the legs flat under the body: forelegs
                // forward, hind legs back (the anchor's z says which).
                let fold = if t.translation.z > 0.0 {
                    -LEG_FOLD_RAD
                } else {
                    LEG_FOLD_RAD
                };
                t.rotation = Quat::from_rotation_x(swing + (fold - swing) * gait.lie);
            }
        }
    }
}
