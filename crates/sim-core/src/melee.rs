//! Melee aim — the swing follows the look ray.
//!
//! Until 2026-09-05 a swing was resolved in a plane: `gather::swing`,
//! `combat::strike`, `mob::strike` and `combat::raid` each scanned their
//! own store for the nearest thing inside a 30° cone about the body's yaw,
//! within a ±3 m vertical window, and pitch was never read. A spear driven
//! at the sky landed on the person in front of you, a swing at the ground
//! felled the tree behind it, and the hitmarker paid the identity rung on
//! every blow because there was no line to cross. The operator's call was
//! *"we need to step back and make this a PROPER VIDEO GAME"*, and this
//! module is that: **one cast from the eye along (yaw, pitch), for the
//! weapon's reach, and the nearest thing it enters is what the swing hit.**
//!
//! # It is the shot's own machinery, pointed at the arm
//!
//! Nothing here is a second hit model. Bodies are found by
//! `ranged::nearest_body` — the same planar quadratic, the same rewound
//! pose, the same span handed to `ranged::part_crossed` for the head and
//! limb bands, so a spear and an arrow cannot disagree about where a skull
//! is. The world is walked by `ranged::world_stop` — ground, then scenery,
//! then built pieces, at `ARROW_STEP_MM` — so a swing stops on exactly the
//! boulder an arrow stops on, and a wall it reaches comes back as the same
//! `Struck` a bullet hands `World::chip`. What is new is small: an exact
//! ray–cylinder solve for the scatter's own occupants ([`node_cast`]),
//! because a gather node has a *cell* to pay out of and the sampled walk
//! only knows that *something* blocked; the same solve for the animal
//! roster ([`mob_cast`]); and the arbitration in [`cast`].
//!
//! # Nearest along the ray wins
//!
//! The old order — node, then player, then animal, then structure — was a
//! rule about which store to ask first, needed because a planar cone could
//! not tell "in the way" from "in the sector". A ray can, so there is no
//! order: whatever the segment enters first is what the arm reached, and
//! everything behind it is shadowed. A player standing in front of a tree
//! takes the blow; a tree standing in front of a player is cover; a torch
//! swung at a stone node thunks into the stone and never reaches the wall
//! behind it. `Swing::Refused`'s whole fall-through contract retired with
//! this, because the case it existed for — a node in the cone eating a
//! swing meant for the person beside it — cannot happen to a ray.
//!
//! # Reach is per kind and the ray is the longest of them
//!
//! `gather::REACH_M` is the arm at a node for every tool (a spoken default);
//! the melee row's `reach_cm` is the arm at a body, an animal and a wall.
//! The ray is cast to the longest, each kind is accepted only inside its
//! own, and a target that is nearest but out of its own reach ends the
//! swing as a whiff — it is still in the way, so nothing behind it is hit
//! either. A bare hand therefore still *finds* the tree it cannot fell,
//! which is what lets the node refuse it with a reason.
//!
//! # What deliberately did not change
//!
//! The weak-spot mark is still a sector around the node judged by where the
//! swinger *stands* (`gather::WEAK_COS`), because that is a mechanic about
//! footwork and the HUD teaches it as one. The swing cadence, the
//! refusals, the payout schedule and the barrel are all `gather::land`'s
//! and untouched. And the sim still knows nothing of a chop or a thrust —
//! the client's `Stroke` is a picture, this is the law it now agrees with.
//!
//! # The client mirrors it by calling it
//!
//! `ui::interact::resolve_swing` used to restate the planar scan; it calls
//! [`node_cast`] now, over its own `Occupants`, with the same quantized yaw
//! and pitch the wire carries. One implementation on both sides is the
//! quantize-both-sides law applied to aiming: the prompt cannot offer a
//! tree the server's ray misses. Since §0ray 2 it asks the rest of the cast
//! too — the snapshot's bodies through `ranged::body_crossing`, its animals
//! through [`animal_entry`], its carcasses through [`carcass_entry`] (for a
//! hand that butchers), the world through [`world_cast`], ranked by
//! [`nearest`] — so a man, a pig or a wall in front of the tree blanks the
//! prompt exactly where it would eat the swing, and a carcass there names
//! the butchering instead.
//!
//! Wall 1 throughout: `+ − × ÷ sqrt min max` and the two LUTs. Wall 2:
//! nothing here allocates. Wall 4: the node cast is nine cells, the mob
//! cast `MAX_MOBS`, the body cast `MAX_PLAYERS`, and the world walk is
//! bounded by the reach over `ARROW_STEP_MM`, capped at
//! `MAX_HITSCAN_SAMPLES` — all on a swing tick only.

use crate::backpack::Backpacks;
use crate::combat::CombatContent;
use crate::fmath::floor_i32;
use crate::gather::{self, REACH_M};
use crate::limits::{ARROW_STEP_MM, MAX_HITSCAN_SAMPLES, MAX_PLAYERS};
use crate::mob::{MobContent, Mobs};
use crate::movement::{Body, POS_XZ_Q, POS_Y_Q};
use crate::occupy::Occupants;
use crate::pitch_lut::pitch_dir;
use crate::ranged::{self, BodyHit, Struck, MM_PER_M};
use crate::rewind::Rewind;
use crate::terrain::{self, Haven, Occupant, Slot, CELL_SIZE, SLOT_SCALE_MAX};
use crate::world::Player;

/// The forgiveness a swing gets at a scatter occupant, metres — added to the
/// occupant's collision radius before the ray is tested against it. **(knob)**
/// `DECISIONS.md` §open, "melee aim v1".
///
/// The reference resolves melee as a sphere cast rather than a line for
/// exactly this: a line that grazes a trunk by a centimetre is a miss the
/// player did not make. Ten centimetres is the width of a hatchet's bit.
/// Bodies and animals get none of it — a 0.4 m capsule is already generous
/// (`collide::CAPSULE_RADIUS_M`), and an animal's volume is content's to
/// size. Pieces get it through `world_stop`'s probe, so a swing and a shot
/// stop on the same plank at the same depth.
pub const MELEE_PROBE_M: f32 = 0.10;

/// The volume a cast tests a **berry bush** against, `(radius, top)` metres
/// at slot scale 1 — because `terrain::occupant_volume` gives the bush none.
/// Since 2026-10-02 a swing passes through a bush and only the `E` pick
/// (`gather::pick`, the client's `resolve_pick`) casts at this volume.
/// **(knob)** `DECISIONS.md` §open, "melee aim v1".
///
/// A bush blocks no body on purpose (you walk through it), so the movement
/// volume is zero and a ray through zero hits nothing: the one gatherable
/// you could always swing at would have become unswingable. Read off what
/// the client draws — `render/plants.rs`'s berry bush is ~1.1 m across and
/// ~1 m tall — and kept a little generous, so a hand that reaches the
/// leaves reaches the bush.
pub const BUSH_SWING_R_M: f32 = 0.55;
/// See [`BUSH_SWING_R_M`].
pub const BUSH_SWING_TOP_M: f32 = 1.2;

/// The volume the `E` pick tests a **hemp plant** against, `(radius, top)`
/// metres at slot scale 1 — the bush's reason: a plant blocks nothing, so it
/// needs a volume of its own to be aimed at. Read off what the client draws
/// (`render/props.rs`'s hemp): a stalk ~1.3 m tall with leaves reaching
/// ~0.35 m out, so the radius takes most of the leaf spread and the top the
/// stalk below its tip. **(knob)**
pub const HEMP_PICK_R_M: f32 = 0.3;
/// See [`HEMP_PICK_R_M`].
pub const HEMP_PICK_TOP_M: f32 = 1.25;
/// A ground pickup's pick volume: about the pile it is drawn as.
pub const PICKUP_PICK_R_M: f32 = 0.35;
pub const PICKUP_PICK_TOP_M: f32 = 0.4;
/// Wild corn's pick volume (`Occupant::WildCorn`): the ripe stalk the client
/// draws, `farm::LOOK_H_M`'s corn height and the bed plant's pick radius.
/// **(knob)**
pub const CORN_PICK_R_M: f32 = 0.3;
/// See [`CORN_PICK_R_M`].
pub const CORN_PICK_TOP_M: f32 = 1.8;
/// A wild pumpkin's: a low vine and its fruit, wider than it is tall.
/// **(knob)**
pub const PUMPKIN_PICK_R_M: f32 = 0.4;
/// See [`PUMPKIN_PICK_R_M`].
pub const PUMPKIN_PICK_TOP_M: f32 = 0.45;

/// The volume a **swing** tests an occupant against, `(radius, top)` metres
/// at slot scale 1: `terrain::occupant_volume` — the same cylinder a body
/// and an arrow collide with — except for the two plants a hand picks, which
/// have a pick volume and no collision volume. One law with one stated
/// exception, so a tree is exactly as wide to a hatchet as it is to a
/// shoulder. A shrub has neither: nothing aims at scenery.
pub const fn swing_volume(o: Occupant) -> (f32, f32) {
    match o {
        Occupant::BerryBush => (BUSH_SWING_R_M, BUSH_SWING_TOP_M),
        Occupant::Hemp => (HEMP_PICK_R_M, HEMP_PICK_TOP_M),
        Occupant::WildCorn => (CORN_PICK_R_M, CORN_PICK_TOP_M),
        Occupant::WildPumpkin => (PUMPKIN_PICK_R_M, PUMPKIN_PICK_TOP_M),
        // A ground pickup: a knee-high pile you bend to.
        o if o.is_pickup() => (PICKUP_PICK_R_M, PICKUP_PICK_TOP_M),
        // The saguaro's trunk: its arms are solid, but a swing aims at the
        // column (`terrain::cactus_column`).
        Occupant::Cactus => (terrain::CACTUS_R_M, terrain::CACTUS_TOP_M),
        other => terrain::occupant_volume(other),
    }
}

/// [`swing_volume`] for this slot: a ball cactus is its own.
pub const fn slot_swing_volume(slot: &terrain::Slot) -> (f32, f32) {
    match slot.occupant {
        Occupant::Cactus => terrain::cactus_column(slot),
        o => swing_volume(o),
    }
}

// The node cast reads the 3×3 ring around the EYE's cell and nothing wider,
// so the ring has to contain every occupant a ray of the longest node reach
// can enter. The nearest edge of the ring is at least one cell away from any
// point of the centre cell; the furthest a swing can reach into an
// occupant's inflated cylinder is the reach plus the widest scaled radius
// plus the probe. This is `terrain::OCCUPANT_PROBE_CELLS`'s own argument,
// with the arm in place of the capsule.
const _: () = {
    let mut widest = 0.0f32;
    let mut i = 0;
    while i < terrain::OCCUPANT_R_M.len() {
        if terrain::OCCUPANT_R_M[i] > widest {
            widest = terrain::OCCUPANT_R_M[i];
        }
        i += 1;
    }
    if BUSH_SWING_R_M > widest {
        widest = BUSH_SWING_R_M;
    }
    if HEMP_PICK_R_M > widest {
        widest = HEMP_PICK_R_M;
    }
    if CORN_PICK_R_M > widest {
        widest = CORN_PICK_R_M;
    }
    if PUMPKIN_PICK_R_M > widest {
        widest = PUMPKIN_PICK_R_M;
    }
    assert!(
        REACH_M + widest * SLOT_SCALE_MAX + MELEE_PROBE_M < CELL_SIZE,
        "a node reach this long can enter an occupant outside the 3x3 ring"
    );
    assert!(terrain::OCCUPANT_PROBE_CELLS >= 1);
};

/// A swing's line of attack, in **millimetres** — `ranged`'s units, because
/// both solvers this module borrows are millimetre functions and a swing
/// must agree with a shot to the bit about where the world is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    /// The eye: the body's quanta as whole millimetres, plus the stance's
    /// eye (`ranged::eye_mm`) — the same origin a bow and a gun fire from, so a
    /// swing clears exactly the cover its owner can see over.
    pub o: (f32, f32, f32),
    /// The whole reach as one segment, so a fraction `t` of it is a distance
    /// `t · len_mm`.
    pub s: (f32, f32, f32),
    /// `|s|`.
    pub len_mm: f32,
}

impl Ray {
    /// The point at fraction `t`, in metres.
    #[inline]
    pub fn at_m(&self, t: f32) -> (f32, f32, f32) {
        (
            (self.o.0 + self.s.0 * t) / MM_PER_M,
            (self.o.1 + self.s.1 * t) / MM_PER_M,
            (self.o.2 + self.s.2 * t) / MM_PER_M,
        )
    }
}

/// The ray a body swings along: from its eye, the way it is looking, for
/// `len_mm`. `yaw` is taken at all sixteen of the wire's bits, as a shot's
/// is (`ranged::aim_dir`), through `fmath` so native and wasm agree; the
/// 256-step `yaw_dir` table aimed the hand up to 1.4° off the crosshair,
/// always to the same side. `pitch` goes through the pitch LUT the shot
/// path uses. `crouched` lowers the eye (v83): a crouched body swings from
/// where its camera is.
pub fn ray(body: &Body, crouched: bool, yaw: u16, pitch: u8, len_mm: f32) -> Ray {
    let (fx, fz) = crate::fmath::sin_cos(f32::from(yaw) * (core::f32::consts::TAU / 65536.0));
    let (ch, sv) = pitch_dir(pitch);
    // `hitscan`'s own arithmetic for the muzzle, verbatim: quanta to whole
    // millimetres in integers, then the eye lift.
    let o = (
        (body.qx * (POS_XZ_Q * MM_PER_M) as i32) as f32,
        (body.qy * (POS_Y_Q * MM_PER_M) as i32 + ranged::eye_mm(crouched)) as f32,
        (body.qz * (POS_XZ_Q * MM_PER_M) as i32) as f32,
    );
    Ray {
        o,
        s: (fx * ch * len_mm, sv * len_mm, fz * ch * len_mm),
        len_mm,
    }
}

/// How far the hand reaches each kind of target, millimetres. Zero means
/// the hand cannot reach that kind at all — it still *finds* it, and the
/// swing ends there as a whiff.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reaches {
    /// A gather node or a barrel: `gather::REACH_M`, whatever is in hand.
    pub node: f32,
    /// A player or an animal: the melee row's `reach_cm`.
    pub body: f32,
    /// A built piece or a solid deployable: the row's `reach_cm` again, but
    /// only for a row with a `structure` column.
    pub structure: f32,
    /// An animal's carcass: the node reach, but only for a hand that
    /// butchers (`MobContent::butcher_for`). Zero otherwise, so a blunt
    /// swing passes through a carcass to whatever is under it.
    pub carcass: f32,
}

impl Reaches {
    /// The reaches for whatever `held` is, off the combat table.
    pub fn for_hand(cc: &CombatContent, held: u16) -> Self {
        Self {
            node: REACH_M * MM_PER_M,
            body: cc
                .swing_melee(held)
                .map_or(0.0, |d| f32::from(d.reach_cm) * 10.0),
            structure: cc
                .held_struct(held)
                .map_or(0.0, |d| f32::from(d.reach_cm) * 10.0),
            carcass: 0.0,
        }
    }

    /// [`Self::for_hand`], plus the carcass reach when `held` butchers.
    pub fn for_hand_butchering(cc: &CombatContent, mc: &MobContent, held: u16) -> Self {
        let mut r = Self::for_hand(cc, held);
        if mc.butcher_for(held).is_some() {
            r.carcass = r.node;
        }
        r
    }

    /// The reach to the body `hit`: [`Self::body`], or for a body lying on
    /// the ground (a sleeper, `BodyHit::part` decided) at least
    /// [`Self::node`], the reach everything else on the ground is swung at.
    /// A 1 m bat from a 1.6 m eye never meets the ground.
    pub fn to_body(&self, hit: &crate::ranged::BodyHit) -> f32 {
        if hit.part.is_some() && self.body > 0.0 {
            self.body.max(self.node)
        } else {
            self.body
        }
    }

    /// The reach to the built thing `struck`: [`Self::structure`], or for a
    /// bag or a board of spikes on the floor at least [`Self::node`], as
    /// [`Self::to_body`] has it for a sleeper.
    fn to_built(self, struck: &Struck) -> f32 {
        if struck.low && self.structure > 0.0 {
            self.structure.max(self.node)
        } else {
            self.structure
        }
    }

    /// How long the ray has to be to find everything any kind can reach.
    pub fn longest(&self) -> f32 {
        self.node
            .max(self.body)
            .max(self.structure)
            .max(self.carcass)
    }
}

/// A scatter occupant the ray entered — any kind the caller asked for.
#[derive(Clone, Copy, Debug)]
pub struct OccupantHit {
    pub cx: u16,
    pub cz: u16,
    /// The slot as the cache resolved it — carried rather than re-queried,
    /// for `gather`'s old `Target` reason: a second lookup is a second
    /// chance to disagree with the thing that was hit.
    pub slot: Slot,
    /// Segment fraction where the ray enters the occupant's swing volume.
    pub t: f32,
    /// The ray struck a felled tree's stump, not a standing occupant.
    pub stump: bool,
}

/// How tall a felled tree's stump stands for a swing, metres at the tree's
/// scale: the drawn stump (`render/props.rs` `STUMP_LIFT_M`, its mesh
/// centred 0.17 m up) plus a hand of forgiveness, as the swing volumes give.
pub const STUMP_TOP_M: f32 = 0.5;

/// A swingable occupant the ray entered: an [`OccupantHit`] with the row
/// `gather::land` pays out of.
#[derive(Clone, Copy, Debug)]
pub struct NodeHit {
    pub cx: u16,
    pub cz: u16,
    /// See [`OccupantHit::slot`].
    pub slot: Slot,
    /// `gather`'s target index: a node's gatherable row, or the barrel.
    pub ni: usize,
    /// Segment fraction where the ray enters the occupant's swing volume.
    pub t: f32,
}

impl NodeHit {
    /// Where the blow scuffs the occupant, metres: the entry point pulled
    /// back onto the occupant's **collision** skin, at the ray's own height
    /// clamped into the occupant's span. `None` for an occupant with no
    /// collision skin — the bush — which has a swing volume and nothing to
    /// draw a mark on.
    ///
    /// The entry point itself sits up to [`MELEE_PROBE_M`] outside the bark,
    /// because the forgiveness inflates the cylinder the ray is tested
    /// against; a decal floating a hand's width off the trunk would read as
    /// a miss drawn as a hit, so the point is projected in from the slot's
    /// axis to the true radius. The direction is slot→entry, which is what
    /// `render/decal.rs::facing` re-derives at the other end.
    pub fn skin(&self, ray: &Ray) -> Option<(f32, f32, f32)> {
        let (r, top) = match self.slot.occupant {
            Occupant::Cactus => terrain::cactus_column(&self.slot),
            _ => terrain::slot_volume(&self.slot),
        };
        if r <= 0.0 || top <= 0.0 {
            return None;
        }
        let (px, py, pz) = ray.at_m(self.t);
        let (dx, dz) = (px - self.slot.x, pz - self.slot.z);
        let d2 = dx * dx + dz * dz;
        let rr = r * self.slot.scale;
        let (mx, mz) = if d2 > rr * rr {
            let k = rr / d2.sqrt();
            (self.slot.x + dx * k, self.slot.z + dz * k)
        } else {
            (px, pz)
        };
        let my = py.max(self.slot.y).min(self.slot.y + top * self.slot.scale);
        Some((mx, my, mz))
    }
}

/// An animal the ray entered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MobHit {
    pub slot: usize,
    /// Segment fraction where the ray enters the animal's volume.
    pub t: f32,
}

/// Where a ray of `o + u·t` (metres) is inside a finite vertical cylinder —
/// `[t_in, t_out]` clipped to the segment, or `None` if it never is.
///
/// The planar half is the quadratic `ranged::nearest_body` finishes for a
/// player; the vertical half is a slab. A ray starting inside enters at 0,
/// so a swinger standing in a bush hits it at once. Wall 1 only.
pub fn cylinder_span(
    o: (f32, f32, f32),
    u: (f32, f32, f32),
    centre: (f32, f32),
    r: f32,
    base: f32,
    top: f32,
) -> Option<(f32, f32)> {
    let (wx, wz) = (o.0 - centre.0, o.2 - centre.1);
    let vv = u.0 * u.0 + u.2 * u.2;
    let ww = wx * wx + wz * wz;
    let (p_in, p_out) = if vv <= 0.0 {
        // Straight up or down: the ray is one column, inside or not.
        if ww >= r * r {
            return None;
        }
        (0.0, 1.0)
    } else {
        let wv = wx * u.0 + wz * u.2;
        let disc = wv * wv - vv * (ww - r * r);
        if disc < 0.0 {
            return None;
        }
        let half = disc.sqrt() / vv;
        let centre_t = -wv / vv;
        (centre_t - half, centre_t + half)
    };
    let (v_in, v_out) = if u.1 == 0.0 {
        if o.1 < base || o.1 >= top {
            return None;
        }
        (0.0, 1.0)
    } else {
        let a = (base - o.1) / u.1;
        let b = (top - o.1) / u.1;
        (a.min(b), a.max(b))
    };
    let t_in = p_in.max(v_in).max(0.0);
    let t_out = p_out.min(v_out).min(1.0);
    (t_in <= t_out).then_some((t_in, t_out))
}

/// The nearest swingable occupant the ray enters — a gather node or a
/// barrel, never a bush (a bush is picked with `E`, `gather::pick`) — over
/// the 3×3 cells around the eye, skipping harvested cells.
/// `None` when the ray enters none.
///
/// [`occupant_cast`] over `gather`'s own target set, so the sim and the
/// client's prompt (`ui::interact::resolve_swing` calls this) agree about
/// what a swing can land on by construction rather than by two predicates
/// kept in step.
pub fn node_cast(seed: u64, occ: &mut Occupants, ray: &Ray) -> Option<NodeHit> {
    let hit = occupant_cast(seed, occ, ray, |o| gather::target_index(o).is_some())?;
    Some(NodeHit {
        cx: hit.cx,
        cz: hit.cz,
        slot: hit.slot,
        // `Some` by the predicate above; the fallback is unreachable and
        // says so rather than unwrapping on the hot path.
        ni: if hit.stump {
            gather::STUMP_NODE
        } else {
            gather::target_index(hit.slot.occupant).unwrap_or(0)
        },
        t: hit.t,
    })
}

/// What `E` opens in the scatter: a world container with a loot table
/// (`worldcont::table_of`). One predicate for [`occupant_cast`]'s two
/// askers, the human client's `[E] OPEN` prompt and the agent player, so
/// they cannot disagree about what a crate is.
pub fn openable(o: Occupant) -> bool {
    crate::worldcont::table_of(o).is_some()
}

/// The plant a hand reaching along `ray` would pick (`E`, `gather::pick`):
/// the nearest occupant the ray enters, if that is a grown
/// [`gather::pickable`] (a berry bush, hemp, wild corn or pumpkin, a ground
/// pickup) — a trunk, a node or a crate in front of it is in the way, and a
/// sprout still growing back has nothing on it yet. The client's `[E] PICK`
/// prompt and the server's agent both ask this, so they agree on which plant.
pub fn pick_cast(seed: u64, occ: &mut Occupants, ray: &Ray) -> Option<OccupantHit> {
    occupant_cast(seed, occ, ray, |o| o != Occupant::None).filter(|h| {
        !h.stump
            && gather::pickable(h.slot.occupant)
            && occ.harvested.standing_pm(h.cx, h.cz) == 1000
    })
}

/// The nearest occupant of a kind `want` accepts that the ray enters, over
/// the 3×3 cells around the eye, skipping harvested cells. `None` when the
/// ray enters none.
///
/// Read through the same memo the movement step and the arrow read
/// (`Occupants::cache`), for the old `gather::swing`'s stated reason: a
/// swing reads the same nine cells the collision path just resolved, and
/// resolving them cold was an 8× tick spike when a hundred cooldowns lined
/// up (`server/bin/profile.rs`, 2026-08-11).
///
/// Public because the client calls it — for the swing prompt through
/// [`node_cast`], and for the open prompt (a crate, a cache) with its own
/// predicate and the container verbs' reach — which is what makes those
/// prompts a mirror of the sim's geometry rather than a restatement of it.
/// `want` is a plain function pointer: nothing here may allocate a closure.
pub fn occupant_cast(
    seed: u64,
    occ: &mut Occupants,
    ray: &Ray,
    want: fn(Occupant) -> bool,
) -> Option<OccupantHit> {
    let o = (ray.o.0 / MM_PER_M, ray.o.1 / MM_PER_M, ray.o.2 / MM_PER_M);
    let u = (ray.s.0 / MM_PER_M, ray.s.1 / MM_PER_M, ray.s.2 / MM_PER_M);
    let pcx = floor_i32(o.0 / CELL_SIZE);
    let pcz = floor_i32(o.2 / CELL_SIZE);
    let mut best: Option<OccupantHit> = None;
    let mut dz = -terrain::OCCUPANT_PROBE_CELLS;
    while dz <= terrain::OCCUPANT_PROBE_CELLS {
        let mut dx = -terrain::OCCUPANT_PROBE_CELLS;
        while dx <= terrain::OCCUPANT_PROBE_CELLS {
            let (cx, cz) = (pcx + dx, pcz + dz);
            dx += 1;
            let slot = occ.cache.slot(seed, occ.table, occ.haven, cx, cz);
            if !want(slot.occupant) {
                continue;
            }
            let (r, top) = slot_swing_volume(&slot);
            if r <= 0.0 || top <= 0.0 {
                continue;
            }
            let Some((t_in, _)) = cylinder_span(
                o,
                u,
                (slot.x, slot.z),
                r * slot.scale + MELEE_PROBE_M,
                slot.y,
                slot.y + top * slot.scale,
            ) else {
                continue;
            };
            if best.is_some_and(|b| t_in >= b.t) {
                continue;
            }
            // Last, and only for a slot the ray actually enters: the life
            // store is a linear scan (`Occupants::blocks_volume`'s order,
            // for its reason). An out-of-island cell resolved to `None`
            // above, so the casts are in range.
            if cx < 0 || cz < 0 {
                continue;
            }
            // A sapling is struck at its own size (tree growth v0): the
            // full-size cylinder above is the cheap outer test.
            let mut stump = false;
            let pm =
                crate::occupy::slot_pm(occ.harvested, seed, cx as u16, cz as u16, slot.occupant);
            let (slot, t_in) = match pm {
                // A felled tree's stump is struck at its own height: the
                // trunk's radius, cut off at `STUMP_TOP_M`.
                0 if slot.occupant == Occupant::Tree
                    && occ.harvested.stump_standing(cx as u16, cz as u16) =>
                {
                    let Some((t, _)) = cylinder_span(
                        o,
                        u,
                        (slot.x, slot.z),
                        r * slot.scale + MELEE_PROBE_M,
                        slot.y,
                        slot.y + STUMP_TOP_M * slot.scale,
                    ) else {
                        continue;
                    };
                    if best.is_some_and(|b| t >= b.t) {
                        continue;
                    }
                    stump = true;
                    (slot, t)
                }
                0 => continue,
                // A worn ore node is struck at what is left of it.
                1000 => match occ
                    .harvested
                    .ore_top_pm(cx as u16, cz as u16, slot.occupant)
                {
                    1000 => (slot, t_in),
                    pm => {
                        let low = crate::occupy::sunk(&slot, pm);
                        let Some((t, _)) = cylinder_span(
                            o,
                            u,
                            (low.x, low.z),
                            r * low.scale + MELEE_PROBE_M,
                            low.y,
                            low.y + top * low.scale,
                        ) else {
                            continue;
                        };
                        if best.is_some_and(|b| t >= b.t) {
                            continue;
                        }
                        (low, t)
                    }
                },
                pm => {
                    let small = crate::occupy::grown(&slot, pm);
                    let Some((t, _)) = cylinder_span(
                        o,
                        u,
                        (small.x, small.z),
                        r * small.scale + MELEE_PROBE_M,
                        small.y,
                        small.y + top * small.scale,
                    ) else {
                        continue;
                    };
                    if best.is_some_and(|b| t >= b.t) {
                        continue;
                    }
                    (small, t)
                }
            };
            best = Some(OccupantHit {
                cx: cx as u16,
                cz: cz as u16,
                slot,
                t: t_in,
                stump,
            });
        }
        dz += 1;
    }
    best
}

/// The nearest living animal the ray enters. An animal is a box on its feet
/// turned to its heading ([`animal_entry`]), sized off its content row
/// (`MobDef::body_r_cm` / `body_h_cm`) — so a level swing from eye height
/// passes clean over a pig, and you look down at what you are hunting.
pub fn mob_cast(mc: &MobContent, mobs: &Mobs, ray: &Ray) -> Option<MobHit> {
    mob_cast_posed(mc, mobs, ray, ranged::Pose::Live)
}

/// [`mob_cast`] with each animal where `pose` says it stood: rewound for a
/// swing or a hitscan, so an animal is struck where the striker's screen
/// drew it (`rewind::Rewind::mob_at`), as a player is.
pub(crate) fn mob_cast_posed(
    mc: &MobContent,
    mobs: &Mobs,
    ray: &Ray,
    pose: ranged::Pose<'_>,
) -> Option<MobHit> {
    let o = (ray.o.0 / MM_PER_M, ray.o.1 / MM_PER_M, ray.o.2 / MM_PER_M);
    let u = (ray.s.0 / MM_PER_M, ray.s.1 / MM_PER_M, ray.s.2 / MM_PER_M);
    // The segment's planar reach: every point of it is within this of `o`.
    let reach = (u.0 * u.0 + u.2 * u.2).sqrt();
    let mut best: Option<MobHit> = None;
    for (slot, m) in mobs.m.iter().enumerate() {
        if !m.alive || m.hp == 0 {
            continue;
        }
        let at = pose.of_mob(slot, m);
        let def = mc.def(m.kind);
        // Out of reach, so the box solve below cannot answer: its planar
        // half-diagonal is under 0.6 × the box's length, and the metre of
        // slack dwarfs any rounding, so this only skips certain misses.
        let len = f32::from(def.body_r_cm) * 0.01 * ANIMAL_LEN_PER_R;
        let (dx, dz) = (o.0 - at.qx as f32 * POS_XZ_Q, o.2 - at.qz as f32 * POS_XZ_Q);
        let far = reach + 0.6 * len + 1.0;
        if dx * dx + dz * dz > far * far {
            continue;
        }
        let Some(t_in) = animal_entry(o, u, def.body_r_cm, def.body_h_cm, &at.body(), at.yaw)
        else {
            continue;
        };
        if best.is_none_or(|b| t_in < b.t) {
            best = Some(MobHit { slot, t: t_in });
        }
    }
    best
}

/// An animal's hit box is this many of its content radius long, nose to
/// tail: 1.43 m for a pig drawn 1.5 m, 1.56 m for a wolf drawn 1.6 m.
pub const ANIMAL_LEN_PER_R: f32 = 2.6;
/// And this share of that length wide: the client's plan massing
/// (`client/tests/mob_volume.rs` `PLAN_ASPECT`).
pub const ANIMAL_WIDTH_PER_LEN: f32 = 0.45;

/// Where a ray `o + u·t` (metres) enters an animal standing at `body`,
/// heading `yaw` (the wire's scale), whose content row sizes it `r_cm` ×
/// `h_cm` — [`mob_cast`]'s per-animal solve, lifted out (§0ray 2) so the
/// client's swing prompt measures a snapshot's animal with the sim's own
/// arithmetic. `None` for a miss, and for a zero volume (the heli's and the
/// sentries' `MobDef::INERT`).
///
/// A box along its heading, not a round column: the column was as wide as
/// the animal was long, so nose-on a pig took hits a body-width either side
/// of it (operator, 2026-10-19: "are hit boxes big and generic?").
pub fn animal_entry(
    o: (f32, f32, f32),
    u: (f32, f32, f32),
    r_cm: u16,
    h_cm: u16,
    body: &Body,
    yaw: u16,
) -> Option<f32> {
    let (r, h) = (f32::from(r_cm) * 0.01, f32::from(h_cm) * 0.01);
    if r <= 0.0 || h <= 0.0 {
        return None;
    }
    let half_len = r * ANIMAL_LEN_PER_R * 0.5;
    let half_w = half_len * ANIMAL_WIDTH_PER_LEN;
    let base = body.qy as f32 * POS_Y_Q;
    let (fx, fz) = crate::yaw_dir(yaw);
    let (wx, wz) = (
        o.0 - body.qx as f32 * POS_XZ_Q,
        o.2 - body.qz as f32 * POS_XZ_Q,
    );
    // The ray in the animal's own frame: along its heading, and across it.
    let along = (wx * fx + wz * fz, u.0 * fx + u.2 * fz);
    let across = (wx * fz - wz * fx, u.0 * fz - u.2 * fx);
    let up = (o.1 - base - h * 0.5, u.1);
    let mut t_in = 0.0f32;
    let mut t_out = 1.0f32;
    for ((p, d), half) in [(along, half_len), (across, half_w), (up, h * 0.5)] {
        if d == 0.0 {
            if p < -half || p > half {
                return None;
            }
            continue;
        }
        let a = (-half - p) / d;
        let b = (half - p) / d;
        t_in = t_in.max(a.min(b));
        t_out = t_out.min(a.max(b));
    }
    (t_in <= t_out).then_some(t_in)
}

/// An animal's carcass the ray entered: the bag index in the store.
#[derive(Clone, Copy, Debug)]
pub struct CarcassHit {
    pub bag: usize,
    pub t: f32,
}

/// The nearest animal carcass along `ray`: a bag whose owner is a pig, wolf
/// or stag slot (a helicopter's or a sentry's is wreckage, not meat), tested
/// as the species' body cylinder lying down — its radius, half its height —
/// or a player's corpse (`backpack::CORPSE_OWNER`), at a body's size.
pub fn carcass_cast(mc: &MobContent, bags: &Backpacks, ray: &Ray) -> Option<CarcassHit> {
    let o = (ray.o.0 / MM_PER_M, ray.o.1 / MM_PER_M, ray.o.2 / MM_PER_M);
    let u = (ray.s.0 / MM_PER_M, ray.s.1 / MM_PER_M, ray.s.2 / MM_PER_M);
    let mut best: Option<CarcassHit> = None;
    for (bag, b) in bags.entries().iter().enumerate() {
        // A player's corpse is cut like an animal's, at a body's size.
        let (r_cm, h_cm) = if b.owner == crate::backpack::CORPSE_OWNER {
            (crate::backpack::CORPSE_R_CM, crate::backpack::CORPSE_H_CM)
        } else {
            let Some(slot) = crate::mob::slot_of_id(b.owner) else {
                continue;
            };
            let kind = crate::mob::kind_of(slot);
            if kind as usize >= crate::mob::MOB_KINDS {
                continue;
            }
            let def = mc.def(kind);
            (def.body_r_cm, def.body_h_cm)
        };
        let lying = Body {
            qx: b.qx,
            qy: b.qy,
            qz: b.qz,
            ..Body::default()
        };
        let Some(t_in) = carcass_entry(o, u, r_cm, h_cm, &lying) else {
            continue;
        };
        if best.is_none_or(|c| t_in < c.t) {
            best = Some(CarcassHit { bag, t: t_in });
        }
    }
    best
}

/// Where a ray `o + u·t` (metres) enters a carcass lying at `at` whose
/// species' content row sizes it `r_cm` × `h_cm` standing — the body
/// cylinder lying down, so its radius and half its height. [`carcass_cast`]'s
/// per-bag solve, lifted out the way [`animal_entry`] was, so the client's
/// swing prompt measures a carcass in the wire's bag list with the sim's own
/// arithmetic (`ui::interact::resolve_swing_shadowed`). `None` for a miss
/// and for a zero volume.
pub fn carcass_entry(
    o: (f32, f32, f32),
    u: (f32, f32, f32),
    r_cm: u16,
    h_cm: u16,
    at: &Body,
) -> Option<f32> {
    let (r, h) = (f32::from(r_cm) * 0.01, f32::from(h_cm) * 0.005);
    if r <= 0.0 || h <= 0.0 {
        return None;
    }
    let base = at.qy as f32 * POS_Y_Q;
    let centre = (at.qx as f32 * POS_XZ_Q, at.qz as f32 * POS_XZ_Q);
    cylinder_span(o, u, centre, r, base, base + h).map(|(t_in, _)| t_in)
}

/// What a swing reached first along its ray.
#[derive(Clone, Copy, Debug)]
pub enum Reached {
    /// Air, for the whole reach — or something in the way that this hand
    /// cannot reach, which ends the swing the same way.
    Nothing,
    /// A gather node or a barrel.
    Node(NodeHit),
    /// Another player. `stop_t` is where the world would have stopped the
    /// ray, for `part_crossed`'s clip: a wall between the chest and the head
    /// means the head was never reached.
    Body { hit: BodyHit, stop_t: f32 },
    /// An animal.
    Mob(MobHit),
    /// An animal's carcass, by a hand that butchers.
    Carcass(CarcassHit),
    /// The world: ground, scenery, or — with `built` — a piece or a solid
    /// deployable, addressed the way `World::chip` charges it. `surf` is the
    /// `ranged::SURF_*` class for the mark.
    World {
        t: f32,
        surf: u8,
        built: Option<Struck>,
    },
}

/// Resolve one already-taken swing: what did the ray from `attacker`'s eye
/// enter first, and is that inside the hand's reach for its kind?
///
/// Five questions, each bounded, none allocating: the body solve over
/// `MAX_PLAYERS` (rewound by `favour`, exactly as a bullet is), the node
/// solve over nine cells, the animal solve over `MAX_MOBS`, the carcass
/// solve over `MAX_BACKPACKS` (only for a hand that butchers), and the world
/// walk over the reach at `ARROW_STEP_MM`. Then the minimum entry fraction
/// wins, ties broken node → body → animal → carcass → world, and the winner is
/// accepted only inside its own reach ([`Reaches`]).
#[allow(clippy::too_many_arguments)]
pub fn cast(
    seed: u64,
    haven: &Haven,
    cols: &crate::collide::ColIndex,
    occ: &mut Occupants,
    players: &[Player; MAX_PLAYERS],
    mobs: &Mobs,
    mc: &MobContent,
    bags: &Backpacks,
    attacker: usize,
    rewind: &Rewind,
    tick: u64,
    favour: u8,
    ray: &Ray,
    reaches: &Reaches,
) -> Reached {
    if ray.len_mm <= 0.0 {
        return Reached::Nothing;
    }
    let owner = players[attacker].id;
    let body = ranged::nearest_body(
        players,
        ray.o,
        ray.s,
        1.0,
        owner,
        ranged::Pose::Rewound {
            rewind,
            tick,
            back: favour,
        },
    );
    let node = node_cast(seed, occ, ray);
    let mob = mob_cast_posed(
        mc,
        mobs,
        ray,
        ranged::Pose::Rewound {
            rewind,
            tick,
            back: favour,
        },
    );
    let carcass = if reaches.carcass > 0.0 {
        carcass_cast(mc, bags, ray)
    } else {
        None
    };
    let world = world_cast(seed, haven, cols, occ, ray);
    nearest(
        &Entered {
            node,
            body,
            mob,
            carcass,
            world,
        },
        ray,
        reaches,
    )
}

/// The world half of [`cast`]: where ground, scenery or a built piece stops
/// the swing's ray, what stopped it (`ranged::SURF_*`), and — for a piece or
/// a solid deployable — the address `World::chip` charges. `(1.0, None,
/// None)` when nothing did.
///
/// Public (§0ray 2) because the client's swing prompt asks it too, over its
/// own collision index and memo: a wall or a bank standing in front of a
/// tree is what the swing meets, so the prompt must not name the tree.
pub fn world_cast(
    seed: u64,
    haven: &Haven,
    cols: &crate::collide::ColIndex,
    occ: &mut Occupants,
    ray: &Ray,
) -> (f32, Option<u8>, Option<Struck>) {
    // The whole reach, sampled as a shot would be. A melee reach is metres,
    // so this is a dozen taps; the cap is the sampler's own and a reach it
    // would coarsen is a content row `validate` refuses.
    let n = ((ray.len_mm / ARROW_STEP_MM as f32) as usize + 1).min(MAX_HITSCAN_SAMPLES);
    ranged::world_stop(seed, haven, cols, occ, ray.o, ray.s, n, n, MELEE_PROBE_M)
}

/// Everything one swing's ray entered, one candidate per store, before
/// [`nearest`] picks among them — what [`cast`] gathers off the sim, and
/// what the client's swing prompt gathers off its snapshot
/// (`ui::interact::resolve_swing_shadowed`).
#[derive(Clone, Copy, Debug)]
pub struct Entered {
    pub node: Option<NodeHit>,
    pub body: Option<BodyHit>,
    pub mob: Option<MobHit>,
    pub carcass: Option<CarcassHit>,
    /// [`world_cast`]'s answer.
    pub world: (f32, Option<u8>, Option<Struck>),
}

/// [`cast`]'s arbitration: the minimum entry fraction wins, ties broken node
/// → body → animal → carcass → world, and the winner is accepted only inside
/// its own reach ([`Reaches`]). One function for the sim's swing and the
/// client's prompt, so the two cannot rank a tree and a pig differently.
pub fn nearest(entered: &Entered, ray: &Ray, reaches: &Reaches) -> Reached {
    let Entered {
        node,
        body,
        mob,
        carcass,
        world: (stop_t, surf, built),
    } = *entered;
    let mut best_t = f32::INFINITY;
    let mut best = Reached::Nothing;
    if let Some(nh) = node {
        best_t = nh.t;
        best = Reached::Node(nh);
    }
    if let Some(b) = body {
        // Entry, not the closest approach: the arbitration is about what the
        // arm meets first, and a chord's midpoint is up to a body's radius
        // deeper than its skin.
        if b.enter < best_t {
            best_t = b.enter;
            best = Reached::Body { hit: b, stop_t };
        }
    }
    if let Some(m) = mob {
        if m.t < best_t {
            best_t = m.t;
            best = Reached::Mob(m);
        }
    }
    if let Some(c) = carcass {
        if c.t < best_t {
            best_t = c.t;
            best = Reached::Carcass(c);
        }
    }
    if let Some(kind) = surf {
        if stop_t < best_t {
            best = Reached::World {
                t: stop_t,
                surf: kind,
                built,
            };
        }
    }

    let within = |t: f32, reach_mm: f32| t * ray.len_mm <= reach_mm;
    match best {
        Reached::Node(nh) if !within(nh.t, reaches.node) => Reached::Nothing,
        Reached::Body { hit, .. } if !within(hit.enter, reaches.to_body(&hit)) => Reached::Nothing,
        Reached::Mob(m) if !within(m.t, reaches.body) => Reached::Nothing,
        Reached::Carcass(c) if !within(c.t, reaches.carcass) => Reached::Nothing,
        // A wall the hand cannot damage is still a wall the swing stopped
        // on: it is marked and not charged.
        Reached::World {
            t,
            surf,
            built: Some(struck),
        } if !within(t, reaches.to_built(&struck)) => Reached::World {
            t,
            surf,
            built: None,
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fmath::fabs;

    /// The cylinder solve, walked from outside: a ray that crosses the axis
    /// enters at the near skin and leaves at the far one.
    #[test]
    fn a_ray_through_the_axis_enters_at_the_near_skin() {
        let span = cylinder_span((0.0, 1.0, 0.0), (4.0, 0.0, 0.0), (2.0, 0.0), 0.5, 0.0, 2.0);
        let (t_in, t_out) = span.expect("the ray crosses the cylinder");
        assert!(fabs(t_in - 1.5 / 4.0) < 1e-6, "entered at t={t_in}");
        assert!(fabs(t_out - 2.5 / 4.0) < 1e-6, "left at t={t_out}");
    }

    /// Passing beside it, or over it, is a miss; starting inside it is a hit
    /// at once.
    #[test]
    fn beside_and_over_miss_and_inside_hits_at_zero() {
        assert!(
            cylinder_span((0.0, 1.0, 0.6), (4.0, 0.0, 0.0), (2.0, 0.0), 0.5, 0.0, 2.0).is_none()
        );
        assert!(
            cylinder_span((0.0, 2.5, 0.0), (4.0, 0.0, 0.0), (2.0, 0.0), 0.5, 0.0, 2.0).is_none()
        );
        let (t_in, _) =
            cylinder_span((2.0, 1.0, 0.0), (4.0, 0.0, 0.0), (2.0, 0.0), 0.5, 0.0, 2.0).unwrap();
        assert_eq!(t_in, 0.0);
    }

    /// A ray aimed down onto a short cylinder's cap enters through the cap,
    /// which is the whole reason the vertical slab is clipped in rather than
    /// tested at the planar entry.
    #[test]
    fn a_downward_ray_enters_through_the_cap() {
        // From (0, 1.6) toward (2, 0.2): passes the planar skin (x = 1.5)
        // at y ≈ 0.55, which is above a 0.4 m top, then drops through the
        // cap at y = 0.4.
        let span = cylinder_span((0.0, 1.6, 0.0), (2.0, -1.4, 0.0), (2.0, 0.0), 0.5, 0.0, 0.4);
        let (t_in, t_out) = span.expect("the ray drops onto the cap");
        let y_in = 1.6 - 1.4 * t_in;
        assert!(fabs(y_in - 0.4) < 1e-5, "entered at y={y_in}, not the cap");
        assert!(t_out >= t_in);
    }

    /// The two picked plants are the occupants whose swing volume is not
    /// their collision volume, and everything else is the collision volume
    /// to the bit — a shrub included, which is (0, 0) both ways.
    #[test]
    fn the_swing_volume_is_the_collision_volume_except_for_the_picked_plants() {
        assert_eq!(terrain::occupant_volume(Occupant::BerryBush), (0.0, 0.0));
        assert_eq!(
            swing_volume(Occupant::BerryBush),
            (BUSH_SWING_R_M, BUSH_SWING_TOP_M)
        );
        assert_eq!(terrain::occupant_volume(Occupant::Hemp), (0.0, 0.0));
        assert_eq!(
            swing_volume(Occupant::Hemp),
            (HEMP_PICK_R_M, HEMP_PICK_TOP_M)
        );
        for o in [
            Occupant::Tree,
            Occupant::StoneNode,
            Occupant::MetalNode,
            Occupant::SulfurNode,
            Occupant::Rock,
            Occupant::BarrelSlot,
            Occupant::CrateSlot,
            Occupant::CacheSlot,
            Occupant::Shrub,
        ] {
            assert_eq!(swing_volume(o), terrain::occupant_volume(o), "{o:?}");
        }
    }

    /// The ray leaves the same eye a shot does and points the way the two
    /// LUTs say: level yaw 0 is +Z, and a down pitch has a negative rise.
    #[test]
    fn the_ray_leaves_the_eye_along_the_luts() {
        let body = Body {
            qx: 100,
            qy: 50,
            qz: -200,
            ..Body::default()
        };
        let r = ray(&body, false, 0, 128, 2000.0);
        assert_eq!(r.o.0, 3000.0);
        assert_eq!(r.o.1, 500.0 + ranged::ARROW_EYE_MM as f32);
        assert_eq!(r.o.2, -6000.0);
        let (fx, fz) = crate::fmath::sin_cos(0.0);
        let (ch, sv) = pitch_dir(128);
        assert_eq!(r.s, (fx * ch * 2000.0, sv * 2000.0, fz * ch * 2000.0));
        let down = ray(&body, false, 0, 64, 2000.0);
        assert!(down.s.1 < 0.0, "a pitch under level points down");
        // Every yaw bit turns the hand: two yaws inside one old 256-step
        // bucket aim apart, as the crosshair does.
        let a = ray(&body, false, 0x4000, 128, 2000.0);
        let b = ray(&body, false, 0x40FF, 128, 2000.0);
        let (dx, dz) = (a.s.0 - b.s.0, a.s.2 - b.s.2);
        assert!(dx * dx + dz * dz > 1.0);
    }
}
