//! Landmarks: the island's ruins, masts, towers, stone rings, container
//! yards and rock formations — anvils, arches, spires — places worth walking
//! to, readable from across the island.
//!
//! **Why a layer and not more `SiteKind`s.** The authored sites (the haven,
//! the waystations, the depot) are few, tiered and wired into the road
//! network and the loot ladder. A 4,096 m island needs more *places* than
//! that — Rust's own maps are dotted with small monuments between the big
//! ones (`reference/MONUMENTS.md`) — and each of these is a kit of boxes and
//! a handful of crates, which the depot already proved is all a monument
//! needs: its boxes are the collision (`blocks`, `ground`, the
//! `depot::blocks` shape), the client draws the same boxes
//! (`render/landmarks.rs`), and its crates are ordinary scatter slots seated
//! at authored anchors (`terrain::scatter`), so looting, respawn and the wire
//! are the ones every crate already has.
//!
//! **Placed once per seed, into `Haven`.** One landmark per 512 m cell at
//! most, kept off the roads, the sites, the water and the steep ground, and
//! its kind chosen by where it stands: a mast on a summit, a tower in the
//! woods, a yard or a stone ring in the open. `terrain::haven` solves the list
//! after the sites and roads exist, so every consumer that already holds a
//! `&Haven` — scatter, collision, the client — has them for free.
//!
//! Every number here is a first cut (operator, 2026-09-28: "more interesting
//! monuments").

use crate::fmath::floor_i32;
use crate::rng::cell_hash;
use crate::terrain::{self, Haven, Occupant};

/// Edge of one landmark cell, metres.
pub const LANDMARK_CELL_M: f32 = 512.0;
/// Landmark cells a side.
pub const LANDMARK_CELLS: usize = (terrain::ISLAND_SIZE / LANDMARK_CELL_M) as usize;
/// The most landmarks an island holds: one per cell.
pub const LANDMARKS: usize = LANDMARK_CELLS * LANDMARK_CELLS;
/// Radius every kit fits inside, metres — the veto and broad-phase disc.
pub const LANDMARK_R_M: f32 = 26.0;
/// Most crates one kit seats.
pub const LANDMARK_CRATES: usize = 4;
/// How far below its base every kit's footings run, metres, so a wall on a
/// slope is rooted on its low side rather than standing on air.
pub const FOOTING_M: f32 = 4.0;

const CH_LANDMARK: u32 = 192;

/// What a landmark is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LandmarkKind {
    /// A steel radio mast on a summit, 40 m tall, with its equipment hut.
    Mast = 0,
    /// A broken stone keep: roofless walls and a corner tower.
    Ruin = 1,
    /// A timber watchtower and a cabin in the woods.
    Tower = 2,
    /// A ring of standing stones around an altar.
    Stones = 3,
    /// A yard of stacked shipping containers.
    Yard = 4,
    /// A rock pillar under a cap far wider than it — the reference game's
    /// anvil and god rocks. The cap overhangs, and a body walks under it.
    Anvil = 5,
    /// Two rock buttresses and the slab across them: a gate in the rock.
    Arch = 6,
    /// A cluster of rock spires, the tallest capped.
    Spires = 7,
    /// A stone quarry cut into foothill rock: a stepped face, cut blocks,
    /// a crane and the cutters' shed. Dry ground between the lowlands and the
    /// summits (`try_site`).
    Quarry = 8,
    /// A roadside comms relay: a fenced pad, a 20 m lattice tower with its
    /// dish, a generator hut and a container. It serves a road, so it
    /// stands within sight of one.
    Relay = 9,
}

/// What a part is made of — the client picks a surface by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Mat {
    Stone = 0,
    Concrete = 1,
    Steel = 2,
    Timber = 3,
    Cargo = 4,
    /// Natural rock: the client draws it as a fractured rock
    /// (`render/boulders.rs`), not a box.
    Rock = 5,
    /// Graded gravel — a worked floor.
    Gravel = 6,
}

impl Mat {
    /// The material role name the Blender dressing and the client share
    /// (`kit::KitMat::role`'s vocabulary).
    pub const fn role(self) -> &'static str {
        match self {
            Mat::Stone => "stone",
            Mat::Concrete => "concrete",
            Mat::Steel => "steel",
            Mat::Timber => "timber",
            Mat::Cargo => "cargo",
            Mat::Rock => "rock",
            Mat::Gravel => "yard",
        }
    }
}

/// One box of a kit, in the landmark's own frame: `[x0, y0, z0, x1, y1, z1]`
/// metres, `y` from the landmark's base.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    pub b: [f32; 6],
    pub mat: Mat,
}

const fn p(x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32, mat: Mat) -> Part {
    Part {
        b: [x0, y0, z0, x1, y1, z1],
        mat,
    }
}

/// A kit's container: local (x, z) and what stands there. Every kind keeps
/// exactly one sealed vault (`Occupant::Vault`), so THE SEVERED GATE opening
/// (`ARC.md` act III) unseals a door at every landmark ("sealed steel doors
/// planted everywhere", §5 M2); its door faces [`vault_face`].
pub type Anchor = (f32, f32, Occupant);

const F: f32 = -FOOTING_M;

// ── The kits ────────────────────────────────────────────────────────────────

const MAST: &[Part] = &[
    // The pad and the hut.
    p(-6.0, F, -6.0, 6.0, 0.3, 6.0, Mat::Concrete),
    p(-14.0, F, -3.0, -8.0, 3.2, 3.0, Mat::Concrete),
    p(-14.4, 3.2, -3.4, -7.6, 3.5, 3.4, Mat::Steel),
    // Four legs.
    p(-1.9, 0.3, -1.9, -1.5, 36.0, -1.5, Mat::Steel),
    p(1.5, 0.3, -1.9, 1.9, 36.0, -1.5, Mat::Steel),
    p(-1.9, 0.3, 1.5, -1.5, 36.0, 1.9, Mat::Steel),
    p(1.5, 0.3, 1.5, 1.9, 36.0, 1.9, Mat::Steel),
    // Girders every nine metres, and a service platform.
    p(-1.9, 9.0, -1.9, 1.9, 9.3, -1.5, Mat::Steel),
    p(-1.9, 9.0, 1.5, 1.9, 9.3, 1.9, Mat::Steel),
    p(-1.9, 18.0, -1.9, 1.9, 18.3, -1.5, Mat::Steel),
    p(-1.9, 18.0, 1.5, 1.9, 18.3, 1.9, Mat::Steel),
    p(-2.8, 24.0, -2.8, 2.8, 24.3, 2.8, Mat::Steel),
    p(-1.9, 30.0, -1.9, 1.9, 30.3, 1.9, Mat::Steel),
    // The antenna and its dishes.
    p(-0.2, 36.0, -0.2, 0.2, 44.0, 0.2, Mat::Steel),
    p(-2.4, 26.0, 1.9, -0.6, 28.0, 2.3, Mat::Steel),
    p(0.8, 32.0, -2.3, 2.6, 33.6, -1.9, Mat::Steel),
    // Guy anchors.
    p(12.0, F, -1.0, 14.0, 0.8, 1.0, Mat::Concrete),
    p(-1.0, F, 12.0, 1.0, 0.8, 14.0, Mat::Concrete),
    p(-1.0, F, -14.0, 1.0, 0.8, -12.0, Mat::Concrete),
];
const MAST_CRATES: &[Anchor] = &[
    (-11.0, 7.0, Occupant::CacheSlot),
    (4.5, 9.0, Occupant::CrateSlot),
    (9.0, -9.0, Occupant::BarrelSlot),
    // South of the hut, off the pad.
    (-11.0, -9.0, Occupant::Vault),
];

const RUIN: &[Part] = &[
    // The keep's walls: a 20 m square, broken to different heights, a gate
    // gap in the south wall and a breach in the east.
    p(-10.0, F, -10.0, -3.0, 5.5, -8.8, Mat::Stone),
    p(3.0, F, -10.0, 10.0, 3.2, -8.8, Mat::Stone),
    p(-10.0, F, 8.8, 10.0, 7.0, 10.0, Mat::Stone),
    p(-10.0, F, -8.8, -8.8, 6.2, 8.8, Mat::Stone),
    p(8.8, F, -8.8, 10.0, 4.4, -1.5, Mat::Stone),
    p(8.8, F, 3.5, 10.0, 2.0, 8.8, Mat::Stone),
    // The corner tower, still standing.
    p(-13.0, F, 6.0, -6.0, 13.5, 13.0, Mat::Stone),
    p(-13.4, 13.5, 5.6, -5.6, 14.3, 13.4, Mat::Stone),
    // Fallen blocks in the court and outside the breach.
    p(2.0, F, 2.0, 4.5, 1.1, 3.6, Mat::Stone),
    p(12.0, F, 0.0, 14.5, 0.9, 2.2, Mat::Stone),
    p(-4.0, F, -4.5, -2.6, 0.8, -2.0, Mat::Stone),
    // The court's old flags.
    p(-8.8, F, -8.8, 8.8, 0.06, 8.8, Mat::Stone),
    // Spoil: where the north range's upper floor came down with its beams,
    // in the south-west corner, and outside the west wall.
    p(-6.0, 0.06, 5.8, -1.0, 0.8, 8.8, Mat::Gravel),
    p(-8.8, 0.06, -8.8, -5.5, 0.7, -7.2, Mat::Gravel),
    p(-12.6, F, -6.0, -10.0, 0.7, -1.0, Mat::Gravel),
    // Somebody's lean-to against the west wall.
    p(-8.8, 0.06, -2.0, -7.0, 2.2, 1.5, Mat::Timber),
];
const RUIN_CRATES: &[Anchor] = &[
    (-4.0, 4.0, Occupant::CacheSlot),
    (5.0, -4.5, Occupant::CrateSlot),
    (0.0, -15.0, Occupant::Vault),
];

const TOWER: &[Part] = &[
    // Four posts, the deck, the rail and the roof.
    p(-2.4, F, -2.4, -1.9, 12.0, -1.9, Mat::Timber),
    p(1.9, F, -2.4, 2.4, 12.0, -1.9, Mat::Timber),
    p(-2.4, F, 1.9, -1.9, 12.0, 2.4, Mat::Timber),
    p(1.9, F, 1.9, 2.4, 12.0, 2.4, Mat::Timber),
    p(-3.0, 9.0, -3.0, 3.0, 9.3, 3.0, Mat::Timber),
    p(-3.0, 9.3, -3.0, 3.0, 10.3, -2.8, Mat::Timber),
    p(-3.0, 9.3, 2.8, 3.0, 10.3, 3.0, Mat::Timber),
    p(-3.5, 12.0, -3.5, 3.5, 12.4, 3.5, Mat::Timber),
    p(-1.0, 12.4, -1.0, 1.0, 13.4, 1.0, Mat::Timber),
    // Cross-bracing low down.
    p(-2.4, 3.0, -2.2, 2.4, 3.3, -2.0, Mat::Timber),
    p(-2.4, 3.0, 2.0, 2.4, 3.3, 2.2, Mat::Timber),
    // The cabin.
    p(6.0, F, -3.0, 12.0, 3.0, 3.0, Mat::Timber),
    p(5.6, 3.0, -3.4, 12.4, 3.4, 3.4, Mat::Timber),
    // A woodpile.
    p(6.0, F, 4.5, 9.0, 1.2, 6.0, Mat::Timber),
];
const TOWER_CRATES: &[Anchor] = &[
    (0.0, 0.0, Occupant::CacheSlot),
    (9.0, -9.0, Occupant::BarrelSlot),
    (-9.0, 8.0, Occupant::Vault),
];

const STONES: &[Part] = &[
    // Eight places on a 12 m ring; the north one a trilithon — two uprights
    // side by side carrying a lintel. (It was one stone under a lintel
    // reaching for a neighbour 45° round the ring, its far end on air.)
    p(-2.6, F, 11.0, -1.0, 5.8, 12.2, Mat::Stone),
    p(1.0, F, 11.0, 2.6, 5.6, 12.2, Mat::Stone),
    p(7.6, F, 7.6, 9.0, 4.6, 8.8, Mat::Stone),
    p(11.0, F, -0.8, 12.2, 6.4, 0.8, Mat::Stone),
    p(7.6, F, -9.0, 9.0, 3.8, -7.6, Mat::Stone),
    p(-0.8, F, -12.2, 0.8, 5.2, -11.0, Mat::Stone),
    p(-9.0, F, -9.0, -7.6, 4.9, -7.6, Mat::Stone),
    p(-12.2, F, -0.8, -11.0, 6.1, 0.8, Mat::Stone),
    p(-9.0, F, 7.6, -7.6, 2.4, 9.0, Mat::Stone),
    p(-3.0, 5.6, 10.8, 3.0, 6.5, 12.4, Mat::Stone),
    // The altar.
    p(-1.8, F, -1.0, 1.8, 1.0, 1.0, Mat::Stone),
    // The broken stone's top, fallen in toward the altar.
    p(-7.4, F, 4.2, -5.9, 0.95, 8.2, Mat::Stone),
    // Cairns between the stones, and the fire ring before the altar.
    p(10.25, F, -4.85, 11.15, 1.1, -3.95, Mat::Stone),
    p(-4.85, F, -11.15, -3.95, 1.1, -10.25, Mat::Stone),
    p(-11.15, F, 3.95, -10.25, 1.1, 4.85, Mat::Stone),
    p(-0.9, F, -4.4, 0.9, 0.25, -2.6, Mat::Stone),
];
const STONES_CRATES: &[Anchor] = &[
    (0.0, 3.5, Occupant::CrateSlot),
    (5.0, -5.0, Occupant::CacheSlot),
    (-17.0, 0.0, Occupant::Vault),
];

const YARD: &[Part] = &[
    // The slab.
    p(-16.0, F, -11.0, 16.0, 0.2, 11.0, Mat::Concrete),
    // Containers, 6.1 × 2.6 × 2.4, some stacked.
    p(-14.0, F, -9.0, -7.9, 2.8, -6.6, Mat::Cargo),
    p(-14.0, 2.8, -9.0, -7.9, 5.4, -6.6, Mat::Cargo),
    p(-14.0, F, -5.6, -7.9, 2.8, -3.2, Mat::Cargo),
    p(-4.0, F, 5.0, 2.1, 2.8, 7.4, Mat::Cargo),
    p(-4.0, 2.8, 5.0, 2.1, 5.4, 7.4, Mat::Cargo),
    p(-4.0, 5.4, 5.0, 2.1, 8.0, 7.4, Mat::Cargo),
    p(5.0, F, -9.5, 7.4, 2.8, -3.4, Mat::Cargo),
    p(10.0, F, 1.0, 16.1, 2.8, 3.4, Mat::Cargo),
    p(10.5, 2.8, 1.5, 16.6, 5.4, 3.9, Mat::Cargo),
    // A gantry over the middle.
    p(-1.0, F, -9.0, -0.5, 9.0, -8.5, Mat::Steel),
    p(-1.0, F, 8.5, -0.5, 9.0, 9.0, Mat::Steel),
    p(-1.2, 9.0, -9.2, -0.3, 9.8, 9.2, Mat::Steel),
];
const YARD_CRATES: &[Anchor] = &[
    (-4.0, -3.0, Occupant::CacheSlot),
    (12.0, -6.0, Occupant::CacheSlot),
    (-10.0, 5.0, Occupant::CrateSlot),
    // On the slab's north-east corner, between the stacks.
    (8.0, 8.0, Occupant::Vault),
];

const ANVIL: &[Part] = &[
    // The foot, broken boulders round it.
    p(-6.5, F, -5.0, 6.0, 2.5, 5.5, Mat::Rock),
    // The pillar, waisted, and the neck the cap sits on.
    p(-3.0, 2.0, -2.6, 3.0, 12.5, 2.6, Mat::Rock),
    p(-4.8, 12.0, -4.0, 4.6, 14.6, 4.0, Mat::Rock),
    // The cap: twice the pillar's width, overhanging on every side.
    p(-8.5, 14.0, -6.0, 8.0, 18.5, 6.5, Mat::Rock),
    // Fallen pieces.
    p(8.0, F, -3.5, 11.5, 1.8, 0.5, Mat::Rock),
    p(-11.5, F, 2.0, -8.5, 1.3, 5.0, Mat::Rock),
    p(2.0, F, 8.0, 4.5, 1.0, 10.0, Mat::Rock),
];
const ANVIL_CRATES: &[Anchor] = &[
    (0.0, -8.5, Occupant::CacheSlot),
    // Off the foot's north-east corner, past the fallen piece.
    (8.0, 9.0, Occupant::Vault),
];

const ARCH: &[Part] = &[
    // The buttresses, and the slab across them 10 m up.
    p(-12.0, F, -4.0, -6.5, 11.0, 4.0, Mat::Rock),
    p(6.0, F, -3.5, 11.5, 10.5, 3.5, Mat::Rock),
    p(-12.5, 10.0, -3.4, 12.0, 14.0, 3.4, Mat::Rock),
    p(-5.0, 13.5, -2.6, 4.0, 15.5, 2.8, Mat::Rock),
    // Rubble in the gate and off its ends.
    p(-2.0, F, 4.5, 1.5, 1.2, 7.0, Mat::Rock),
    p(13.0, F, -2.0, 16.0, 2.0, 1.5, Mat::Rock),
    p(-16.5, F, 1.0, -13.5, 1.6, 4.5, Mat::Rock),
];
const ARCH_CRATES: &[Anchor] = &[
    (0.0, 0.0, Occupant::CrateSlot),
    (-4.0, -11.0, Occupant::Vault),
];

const SPIRES: &[Part] = &[
    p(-10.0, F, -3.0, -5.5, 12.0, 1.5, Mat::Rock),
    p(-2.5, F, 3.5, 2.5, 16.0, 8.0, Mat::Rock),
    p(-3.8, 15.0, 2.4, 3.8, 18.5, 9.2, Mat::Rock),
    p(5.0, F, -6.5, 9.5, 9.0, -2.0, Mat::Rock),
    p(0.5, F, -11.0, 4.0, 6.0, -7.5, Mat::Rock),
    p(-13.0, F, 6.0, -9.5, 5.0, 9.5, Mat::Rock),
    p(9.0, F, 5.0, 12.5, 3.5, 8.5, Mat::Rock),
];
const SPIRES_CRATES: &[Anchor] = &[
    (-1.0, -3.0, Occupant::CacheSlot),
    (10.0, 2.0, Occupant::Vault),
];

const QUARRY: &[Part] = &[
    // The cut: a high back face, a bench below it, and the two side walls,
    // all the hill's own rock — the dressing works their inner faces.
    p(-16.0, F, 8.0, 16.0, 7.0, 12.0, Mat::Rock),
    p(-14.0, F, 4.0, 14.0, 3.0, 8.0, Mat::Rock),
    p(-18.0, F, -6.0, -14.0, 5.5, 12.0, Mat::Rock),
    p(14.0, F, -6.0, 18.0, 4.5, 12.0, Mat::Rock),
    // Cut blocks on the floor.
    p(-6.0, F, -4.0, -3.8, 1.5, -2.0, Mat::Stone),
    p(-3.0, F, -6.5, -0.8, 1.2, -4.5, Mat::Stone),
    p(5.0, F, -3.5, 7.6, 1.0, -1.0, Mat::Stone),
    p(1.0, F, 0.5, 3.2, 2.2, 2.5, Mat::Stone),
    // The crane: a mast and its jib over the floor.
    p(9.6, F, -9.6, 10.4, 12.0, -8.8, Mat::Steel),
    p(2.0, 11.4, -9.5, 11.0, 12.0, -8.9, Mat::Steel),
    // The cutters' shed, and its roof.
    p(-14.0, F, -18.0, -6.0, 3.0, -12.0, Mat::Timber),
    p(-14.5, 3.0, -18.5, -5.5, 3.3, -11.5, Mat::Timber),
    // The worked floor, graded from the faces out past the shed: the
    // ground itself, levelled (`QUARRY_STAMPS`), and the grit on it.
    p(-14.0, F, -19.0, 14.0, 0.02, 4.0, Mat::Gravel),
    // The crane's winch on its skid, the hopper the conveyor feeds and the
    // conveyor's trestle, a tipping cart on its rails, drums by the shed and
    // a floodlight over the floor.
    p(10.8, F, -11.4, 13.0, 1.5, -9.6, Mat::Steel),
    p(5.5, 0.02, -9.0, 8.5, 5.0, -6.0, Mat::Steel),
    p(6.8, 0.02, -0.6, 7.2, 3.9, -0.2, Mat::Steel),
    p(-12.2, 0.02, -3.0, -10.8, 1.3, -1.2, Mat::Steel),
    p(-4.8, 0.02, -16.0, -3.6, 1.15, -14.8, Mat::Steel),
    p(-5.6, 0.02, -11.4, -5.3, 7.0, -11.1, Mat::Steel),
    // A wheel loader parked on its own ruts, bucket down toward the faces.
    p(-2.9, 0.02, -15.6, -0.3, 3.1, -9.0, Mat::Steel),
    // Steps cut up the bench's face, each a body's step: the way up to it.
    p(-9.2, F, 0.4, -7.6, 0.5, 4.0, Mat::Stone),
    p(-9.2, F, 1.0, -7.6, 1.0, 4.0, Mat::Stone),
    p(-9.2, F, 1.6, -7.6, 1.5, 4.0, Mat::Stone),
    p(-9.2, F, 2.2, -7.6, 2.0, 4.0, Mat::Stone),
    p(-9.2, F, 2.8, -7.6, 2.5, 4.0, Mat::Stone),
    p(-9.2, F, 3.4, -7.6, 3.0, 4.0, Mat::Stone),
];
const QUARRY_CRATES: &[Anchor] = &[
    (-10.0, -9.0, Occupant::CrateSlot),
    (6.0, -14.0, Occupant::Vault),
    (0.0, -2.0, Occupant::BarrelSlot),
];

const RELAY: &[Part] = &[
    // The pad, and its fence with a gate gap in the south side.
    p(-9.0, F, -9.0, 9.0, 0.25, 9.0, Mat::Concrete),
    p(-9.0, 0.25, 8.8, 9.0, 2.0, 9.0, Mat::Steel),
    p(-9.0, 0.25, -9.0, -2.0, 2.0, -8.8, Mat::Steel),
    p(2.0, 0.25, -9.0, 9.0, 2.0, -8.8, Mat::Steel),
    p(-9.0, 0.25, -8.8, -8.8, 2.0, 8.8, Mat::Steel),
    p(8.8, 0.25, -8.8, 9.0, 2.0, 8.8, Mat::Steel),
    // The tower: four legs, two platforms, the antenna and a dish.
    p(1.8, 0.25, 1.8, 2.2, 20.0, 2.2, Mat::Steel),
    p(3.8, 0.25, 1.8, 4.2, 20.0, 2.2, Mat::Steel),
    p(1.8, 0.25, 3.8, 2.2, 20.0, 4.2, Mat::Steel),
    p(3.8, 0.25, 3.8, 4.2, 20.0, 4.2, Mat::Steel),
    p(1.8, 10.0, 1.8, 4.2, 10.3, 4.2, Mat::Steel),
    p(1.5, 20.0, 1.5, 4.5, 20.3, 4.5, Mat::Steel),
    p(2.85, 20.3, 2.85, 3.15, 26.0, 3.15, Mat::Steel),
    p(4.2, 16.0, 2.4, 4.6, 17.6, 3.6, Mat::Steel),
    // The generator hut and its roof, and a container by the gate.
    p(-7.5, 0.25, 2.0, -2.5, 3.0, 7.0, Mat::Concrete),
    p(-7.8, 3.0, 1.7, -2.2, 3.25, 7.3, Mat::Steel),
    p(-7.5, 0.25, -7.0, -5.1, 2.6, -1.0, Mat::Cargo),
    // What a working compound leaves about: the generator's fuel tank behind
    // the hut, the cabinets the tower's feeders run from, a pallet of drums,
    // a cable drum, two floodlights, and barriers either side of the gate.
    p(-7.6, 0.25, 7.25, -4.0, 1.75, 8.55, Mat::Steel),
    p(-0.8, 0.25, 2.2, 0.8, 1.9, 2.9, Mat::Steel),
    p(-4.4, 0.25, -1.4, -3.2, 1.25, -0.2, Mat::Steel),
    p(6.0, 0.25, -1.4, 7.4, 1.65, -0.6, Mat::Timber),
    p(8.2, 0.25, 8.2, 8.5, 7.0, 8.5, Mat::Steel),
    p(-8.5, 0.25, -8.5, -8.2, 7.0, -8.2, Mat::Steel),
    p(-5.0, F, -11.6, -2.6, 0.85, -11.0, Mat::Concrete),
    p(2.6, F, -11.6, 5.0, 0.85, -11.0, Mat::Concrete),
];
const RELAY_CRATES: &[Anchor] = &[
    (-4.0, -5.0, Occupant::CrateSlot),
    // Clear of the fence on both sides of its corner.
    (7.4, -6.0, Occupant::Vault),
];

/// The boxes of a kind.
pub const fn parts(kind: LandmarkKind) -> &'static [Part] {
    match kind {
        LandmarkKind::Mast => MAST,
        LandmarkKind::Ruin => RUIN,
        LandmarkKind::Tower => TOWER,
        LandmarkKind::Stones => STONES,
        LandmarkKind::Yard => YARD,
        LandmarkKind::Anvil => ANVIL,
        LandmarkKind::Arch => ARCH,
        LandmarkKind::Spires => SPIRES,
        LandmarkKind::Quarry => QUARRY,
        LandmarkKind::Relay => RELAY,
    }
}

/// The crate anchors of a kind.
pub const fn anchors(kind: LandmarkKind) -> &'static [Anchor] {
    match kind {
        LandmarkKind::Mast => MAST_CRATES,
        LandmarkKind::Ruin => RUIN_CRATES,
        LandmarkKind::Tower => TOWER_CRATES,
        LandmarkKind::Stones => STONES_CRATES,
        LandmarkKind::Yard => YARD_CRATES,
        LandmarkKind::Anvil => ANVIL_CRATES,
        LandmarkKind::Arch => ARCH_CRATES,
        LandmarkKind::Spires => SPIRES_CRATES,
        LandmarkKind::Quarry => QUARRY_CRATES,
        LandmarkKind::Relay => RELAY_CRATES,
    }
}

/// Where a kind's vault door faces, as a bearing byte in the kit's frame
/// (0 local +Z, 64 +X, 128 −Z, 192 −X): out of the kit, or across open
/// ground, never at a wall (`tests/vault.rs` walks up to every door).
pub const fn vault_face(kind: LandmarkKind) -> u8 {
    match kind {
        LandmarkKind::Mast => 128,
        LandmarkKind::Ruin => 128,
        LandmarkKind::Tower => 224,
        LandmarkKind::Stones => 192,
        LandmarkKind::Yard => 0,
        LandmarkKind::Anvil => 32,
        LandmarkKind::Arch => 128,
        LandmarkKind::Spires => 64,
        LandmarkKind::Quarry => 128,
        LandmarkKind::Relay => 192,
    }
}

/// The built kinds — the ones `ci/site_kit.py` dresses into
/// `assets/models/site/mark_<slug>.glb`. The rock kinds are drawn by the
/// boulders' builder instead.
pub const DRESSED: [LandmarkKind; 7] = [
    LandmarkKind::Mast,
    LandmarkKind::Ruin,
    LandmarkKind::Tower,
    LandmarkKind::Stones,
    LandmarkKind::Yard,
    LandmarkKind::Relay,
    LandmarkKind::Quarry,
];

/// A kind's file-name stem.
pub const fn slug(kind: LandmarkKind) -> &'static str {
    match kind {
        LandmarkKind::Mast => "mast",
        LandmarkKind::Ruin => "ruin",
        LandmarkKind::Tower => "tower",
        LandmarkKind::Stones => "stones",
        LandmarkKind::Yard => "yard",
        LandmarkKind::Anvil => "anvil",
        LandmarkKind::Arch => "arch",
        LandmarkKind::Spires => "spires",
        LandmarkKind::Quarry => "quarry",
        LandmarkKind::Relay => "relay",
    }
}

/// A kind's boxes and crate anchors as the Blender dresser's kit JSON
/// (`kit::dump`'s shape), named `mark_<slug>`; `ci/kits/mark_<slug>.json`.
pub fn dump(kind: LandmarkKind, w: &mut impl core::fmt::Write) -> core::fmt::Result {
    write!(w, "{{\"name\":\"mark_{}\",\"parts\":[", slug(kind))?;
    for (i, p) in parts(kind).iter().enumerate() {
        if i > 0 {
            w.write_str(",")?;
        }
        let b = p.b;
        write!(
            w,
            "\n{{\"b\":[{},{},{},{},{},{}],\"mat\":\"{}\",\"flags\":0,\"door\":0}}",
            b[0],
            b[1],
            b[2],
            b[3],
            b[4],
            b[5],
            p.mat.role()
        )?;
    }
    w.write_str("],\"anchors\":[")?;
    for (i, (x, z, o)) in anchors(kind).iter().enumerate() {
        if i > 0 {
            w.write_str(",")?;
        }
        let kind = if *o == Occupant::Vault {
            "vault"
        } else {
            "crate"
        };
        write!(w, "\n{{\"kind\":\"{kind}\",\"at\":[{x},0,{z}]}}")?;
    }
    w.write_str("]}\n")
}

/// A kind's name, for the map.
pub const fn name(kind: LandmarkKind) -> &'static str {
    match kind {
        LandmarkKind::Mast => "Radio Mast",
        LandmarkKind::Ruin => "Old Keep",
        LandmarkKind::Tower => "Watchtower",
        LandmarkKind::Stones => "Standing Stones",
        LandmarkKind::Yard => "Container Yard",
        LandmarkKind::Anvil => "Anvil Rock",
        LandmarkKind::Arch => "Arch Rock",
        LandmarkKind::Spires => "The Spires",
        LandmarkKind::Quarry => "Stone Quarry",
        LandmarkKind::Relay => "Relay Station",
    }
}

const _: () = {
    // Every kit and every anchor inside the disc the vetoes and the
    // broad phase use.
    let kinds = [
        LandmarkKind::Mast,
        LandmarkKind::Ruin,
        LandmarkKind::Tower,
        LandmarkKind::Stones,
        LandmarkKind::Yard,
        LandmarkKind::Anvil,
        LandmarkKind::Arch,
        LandmarkKind::Spires,
        LandmarkKind::Quarry,
        LandmarkKind::Relay,
    ];
    let mut k = 0;
    while k < kinds.len() {
        let ps = parts(kinds[k]);
        let mut i = 0;
        while i < ps.len() {
            let b = ps[i].b;
            assert!(b[0] < b[3] && b[1] < b[4] && b[2] < b[5]);
            let mut c = 0;
            while c < 4 {
                let x = if c & 1 == 0 { b[0] } else { b[3] };
                let z = if c & 2 == 0 { b[2] } else { b[5] };
                assert!(x * x + z * z <= LANDMARK_R_M * LANDMARK_R_M);
                c += 1;
            }
            i += 1;
        }
        let a = anchors(kinds[k]);
        assert!(a.len() <= LANDMARK_CRATES);
        let mut vaults = 0;
        let mut i = 0;
        while i < a.len() {
            assert!(a[i].0 * a[i].0 + a[i].1 * a[i].1 <= LANDMARK_R_M * LANDMARK_R_M);
            if matches!(a[i].2, Occupant::Vault) {
                vaults += 1;
                // A scatter cell holds one occupant and the first anchor in
                // it wins, so a vault keeps more than a cell's diagonal
                // (8·√2 ≈ 11.31 m) from every other anchor: no two points
                // that far apart share an 8 m cell, at any bearing. A proof
                // that the vault is never the one dropped, not a margin.
                let mut j = 0;
                while j < a.len() {
                    let (dx, dz) = (a[i].0 - a[j].0, a[i].1 - a[j].1);
                    assert!(
                        j == i
                            || dx * dx + dz * dz
                                > 2.0 * terrain::CELL_SIZE * terrain::CELL_SIZE + 1.0
                    );
                    j += 1;
                }
            }
            i += 1;
        }
        // Exactly one door per landmark, every kind.
        assert!(vaults == 1);
        k += 1;
    }
    assert!(LANDMARK_CELLS * LANDMARK_CELLS == LANDMARKS);
    // The island's vaults fit their cap — one a landmark, the town's, the
    // ziggurat's and the labs' (`limits::MAX_VAULTS`) — and leave the world-container
    // store most of its room.
    let mut zig = 0;
    let mut i = 0;
    while i < crate::monument::CRATES.len() {
        if matches!(crate::monument::CRATES[i].3, Occupant::Vault) {
            zig += 1;
        }
        i += 1;
    }
    let mut labs = 0;
    let mut k = 0;
    while k < crate::limits::MAX_LABS {
        let crates = crate::lab::LABS[k].crates;
        let mut i = 0;
        while i < crates.len() {
            if matches!(crates[i].4, Occupant::Vault) {
                labs += 1;
            }
            i += 1;
        }
        k += 1;
    }
    assert!(LANDMARKS + 1 + zig + labs <= crate::limits::MAX_VAULTS);
    assert!(crate::limits::MAX_VAULTS * 3 <= crate::limits::MAX_WORLD_CONTS);
};

/// One placed landmark.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Landmark {
    pub x: f32,
    pub z: f32,
    /// The base every part's `y` is measured from.
    pub y: f32,
    /// Bearing, as the high byte of a yaw-LUT index.
    pub yaw: u8,
    pub kind: LandmarkKind,
    pub live: bool,
    /// The lab cut under it (`lab::choose`): 1 + its prefab, 0 for none.
    pub lab: u8,
}

impl Landmark {
    pub const NONE: Landmark = Landmark {
        x: 0.0,
        z: 0.0,
        y: 0.0,
        yaw: 0,
        kind: LandmarkKind::Ruin,
        live: false,
        lab: 0,
    };
}

/// An island with no landmarks — fixtures, and `Haven`s built before the
/// solve.
pub const NO_MARKS: [Landmark; LANDMARKS] = [Landmark::NONE; LANDMARKS];

/// Local +Z is the landmark's bearing; the depot's convention.
pub fn to_world(m: &Landmark, x: f32, z: f32) -> (f32, f32) {
    let (s, c) = crate::yaw_dir((m.yaw as u16) << 8);
    (m.x + x * c + z * s, m.z - x * s + z * c)
}

pub fn to_local(m: &Landmark, x: f32, z: f32) -> (f32, f32) {
    let (s, c) = crate::yaw_dir((m.yaw as u16) << 8);
    let (dx, dz) = (x - m.x, z - m.z);
    (dx * c - dz * s, dx * s + dz * c)
}

fn near(m: &Landmark, x: f32, z: f32, pad: f32) -> bool {
    let (dx, dz) = (x - m.x, z - m.z);
    let r = LANDMARK_R_M + pad;
    m.live && dx * dx + dz * dz <= r * r
}

/// Whether any landmark's disc, padded by `pad`, covers (`x`, `z`).
pub fn covers(marks: &[Landmark], x: f32, z: f32, pad: f32) -> bool {
    marks.iter().any(|m| near(m, x, z, pad))
}

/// Whether a landmark's boxes stop a volume of radius `r`, height `h`, feet
/// at `feet` — `depot::blocks`'s shape.
pub fn blocks(marks: &[Landmark], x: f32, z: f32, feet: f32, r: f32, h: f32) -> bool {
    for m in marks {
        if !near(m, x, z, r) {
            continue;
        }
        let (lx, lz) = to_local(m, x, z);
        let stair = m.lab != 0 && crate::lab::over_stair(m, lx, lz);
        for part in parts(m.kind) {
            if stair && is_floor(part) {
                continue;
            }
            let b = part.b;
            // A top within a step of the feet is ground, not a wall
            // (`ground` below answers it).
            if feet + crate::movement::STEP_UP >= m.y + b[4] || feet + h <= m.y + b[1] {
                continue;
            }
            let dx = lx - lx.clamp(b[0], b[3]);
            let dz = lz - lz.clamp(b[2], b[5]);
            if dx * dx + dz * dz < r * r {
                return true;
            }
        }
    }
    false
}

/// The highest landmark surface within a step of `feet` under a disc of
/// radius `r` at (`x`, `z`) — `r` 0 is the point; a body passes the capsule
/// radius, the footprint `blocks` stops it with (`kit::ground_local`'s
/// reason).
pub fn ground(marks: &[Landmark], x: f32, z: f32, feet: f32, r: f32) -> f32 {
    let mut best = crate::collide::NO_SURFACE;
    for m in marks {
        if !near(m, x, z, r) {
            continue;
        }
        let (lx, lz) = to_local(m, x, z);
        let stair = m.lab != 0 && crate::lab::over_stair(m, lx, lz);
        for part in parts(m.kind) {
            if stair && is_floor(part) {
                continue;
            }
            let b = part.b;
            let top = m.y + b[4];
            let dx = lx - lx.clamp(b[0], b[3]);
            let dz = lz - lz.clamp(b[2], b[5]);
            if dx * dx + dz * dz <= r * r && top <= feet + crate::movement::STEP_UP {
                best = best.max(top);
            }
        }
    }
    best
}

/// Crate `k` of a landmark in world space: `(x, z, yaw, occupant)`. A
/// vault's yaw turns its door to [`vault_face`]; a crate's is a spread.
pub fn anchor(m: &Landmark, k: usize) -> Option<(f32, f32, u8, Occupant)> {
    let a = anchors(m.kind).get(k)?;
    let (x, z) = to_world(m, a.0, a.1);
    let turn = if a.2 == Occupant::Vault {
        vault_face(m.kind)
    } else {
        (k as u8).wrapping_mul(71)
    };
    Some((x, z, m.yaw.wrapping_add(turn), a.2))
}

#[inline]
fn unit(h: u64, shift: u32) -> f32 {
    ((h >> shift) & 0xFFFF) as f32 * (1.0 / 65_536.0)
}

/// Clearance kept from a road's centreline, beyond the kit's own disc.
const ROAD_CLEAR_M: f32 = 18.0;
/// Clearance kept from a site's blend radius.
const SITE_CLEAR_M: f32 = 40.0;
/// Share of land cells that hold a landmark.
const DENSITY: f32 = 0.7;
/// A relay stands no further than this from a road's centreline (and no
/// nearer than the landmark's own road clearance).
const RELAY_ROAD_M: f32 = LANDMARK_R_M + ROAD_CLEAR_M + 50.0;
/// A quarry's foothills start this high.
const QUARRY_MIN_H: f32 = 26.0;

/// Every landmark on the island, solved once per seed against the sites and
/// roads already in `pad`.
pub fn solve(seed: u64, pad: &Haven) -> [Landmark; LANDMARKS] {
    let mut out = NO_MARKS;
    let mut lat = terrain::Lattice::new();
    for cz in 0..LANDMARK_CELLS {
        for cx in 0..LANDMARK_CELLS {
            let h = cell_hash(seed, cx as i32, cz as i32, CH_LANDMARK);
            if unit(h, 0) >= DENSITY {
                continue;
            }
            // A few tries at a spot inside the cell's middle.
            let mut t = 0u32;
            while t < 6 {
                let ht = cell_hash(seed, cx as i32, cz as i32, CH_LANDMARK + 1 + t);
                t += 1;
                let margin = LANDMARK_R_M + 40.0;
                let span = LANDMARK_CELL_M - 2.0 * margin;
                let x = cx as f32 * LANDMARK_CELL_M + margin + unit(ht, 0) * span;
                let z = cz as f32 * LANDMARK_CELL_M + margin + unit(ht, 16) * span;
                let Some(m) = try_site(seed, pad, &mut lat, x, z, ht) else {
                    continue;
                };
                out[cz * LANDMARK_CELLS + cx] = m;
                break;
            }
        }
    }
    out
}

fn try_site(
    seed: u64,
    pad: &Haven,
    lat: &mut terrain::Lattice,
    x: f32,
    z: f32,
    h: u64,
) -> Option<Landmark> {
    let y0 = terrain::height_memo(lat, seed, x, z);
    if y0 < terrain::BEACH_MAX_H + 3.0 {
        return None;
    }
    // Level enough to build on: the ground across the kit's disc may not
    // spread more than a few metres.
    let k = LANDMARK_R_M * 0.75;
    let (mut lo, mut hi) = (y0, y0);
    for (ox, oz) in [
        (k, 0.0),
        (-k, 0.0),
        (0.0, k),
        (0.0, -k),
        (k * 0.7, k * 0.7),
        (-k * 0.7, -k * 0.7),
    ] {
        let y = terrain::height_memo(lat, seed, x + ox, z + oz);
        lo = lo.min(y);
        hi = hi.max(y);
    }
    // Built on the centre's height: the footings reach `FOOTING_M` down, so
    // the low side may fall away that far less a margin, and the high side
    // may bury a ground-floor part by no more than a door's height.
    if y0 - lo > FOOTING_M - 0.5 || hi - y0 > 2.5 || lo < terrain::LAND_MIN_H + 1.0 {
        return None;
    }
    // Off every road and site.
    let road = LANDMARK_R_M + ROAD_CLEAR_M;
    if pad.ring.dist2(x, z) < road * road {
        return None;
    }
    for sr in pad.roads.iter() {
        if sr.live && sr.dist2(x, z) < road * road {
            return None;
        }
    }
    let clear = |sx: f32, sz: f32, fp: &terrain::SiteFootprint| {
        let d = fp.blend_m + SITE_CLEAR_M + LANDMARK_R_M;
        let (dx, dz) = (x - sx, z - sz);
        dx * dx + dz * dz >= d * d
    };
    if !clear(pad.x, pad.z, &terrain::HAVEN_FOOTPRINT) {
        return None;
    }
    for ws in pad.minor.iter() {
        if ws.live && !clear(ws.x, ws.z, terrain::site_footprint(ws.kind)) {
            return None;
        }
    }
    if pad.town.live && !clear(pad.town.x, pad.town.z, &crate::town::TOWN_FOOTPRINT) {
        return None;
    }
    if pad.ziggurat.live
        && !clear(
            pad.ziggurat.x,
            pad.ziggurat.z,
            &crate::monument::ZIG_FOOTPRINT,
        )
    {
        return None;
    }
    // The kind by where it stands.
    let moist = terrain::moisture_memo(lat, seed, x, z);
    let roll = unit(h, 32);
    // How far the nearest road runs, for the relay, which serves one.
    let mut road_d2 = pad.ring.dist2(x, z);
    for sr in pad.roads.iter() {
        if sr.live {
            road_d2 = road_d2.min(sr.dist2(x, z));
        }
    }
    // The new kinds' own draw, re-mixed rather than read off `h`'s high
    // bits: those are the yaw's, and a pick sharing them would turn every
    // relay to one half of the compass.
    let pick = unit(crate::rng::splitmix64(h), 0);
    let kind = if road_d2 <= RELAY_ROAD_M * RELAY_ROAD_M && y0 <= 42.0 && pick < 0.5 {
        // Within sight of a road and off the summits: the relay it serves.
        LandmarkKind::Relay
    } else if (QUARRY_MIN_H..=42.0).contains(&y0) && moist <= 0.05 && pick < 0.45 {
        // Dry foothills: the rock is near the surface and nothing grows on it.
        LandmarkKind::Quarry
    } else if y0 > 42.0 {
        if roll < 0.4 {
            LandmarkKind::Mast
        } else if roll < 0.6 {
            LandmarkKind::Stones
        } else if roll < 0.8 {
            LandmarkKind::Anvil
        } else {
            LandmarkKind::Spires
        }
    } else if moist > 0.05 {
        if roll < 0.4 {
            LandmarkKind::Tower
        } else if roll < 0.7 {
            LandmarkKind::Ruin
        } else if roll < 0.85 {
            LandmarkKind::Arch
        } else {
            LandmarkKind::Mast
        }
    } else if roll < 0.22 {
        LandmarkKind::Yard
    } else if roll < 0.4 {
        LandmarkKind::Ruin
    } else if roll < 0.52 {
        LandmarkKind::Stones
    } else if roll < 0.64 {
        LandmarkKind::Mast
    } else if roll < 0.76 {
        LandmarkKind::Arch
    } else if roll < 0.88 {
        LandmarkKind::Anvil
    } else {
        LandmarkKind::Spires
    };
    Some(Landmark {
        x,
        z,
        y: y0,
        yaw: (h >> 48) as u8,
        kind,
        live: true,
        lab: 0,
    })
}

/// How a landmark reshapes the ground it stands in: a rectangle in its own
/// frame (`[x0, z0, x1, z1]`), the height it takes the ground to above the
/// landmark's base, and how far past each side (`[−x, −z, +x, +z]`) the
/// ground eases back to the wild — `MONUMENTS.md` §3's height stamp, a
/// profile per side rather than a radius.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stamp {
    pub r: [f32; 4],
    pub y: f32,
    /// Raise only: the ground comes up to `y` where it is lower and is left
    /// where it is higher. Otherwise it is levelled to `y` both ways.
    pub fill: bool,
    pub band: [f32; 4],
}

const fn flat(r: [f32; 4], band: [f32; 4]) -> Stamp {
    Stamp {
        r,
        y: 0.0,
        fill: false,
        band,
    }
}

const fn fill(r: [f32; 4], y: f32, band: [f32; 4]) -> Stamp {
    Stamp {
        r,
        y,
        fill: true,
        band,
    }
}

/// A side the stamp stops dead at: under a wall, where nothing shows.
const HARD: f32 = 0.05;

/// The quarry: the hill brought up behind and beside the rock walls to just
/// under their rims, so they are cut faces and not boxes, then the floor
/// levelled — tight under the walls, a long apron out of the open side.
const QUARRY_STAMPS: &[Stamp] = &[
    fill([-18.0, 8.0, 18.0, 12.0], 6.2, [12.0, HARD, 12.0, 14.0]),
    fill([-18.0, -6.0, -14.0, 12.0], 4.8, [12.0, 9.0, HARD, HARD]),
    fill([14.0, -6.0, 18.0, 12.0], 3.8, [HARD, 9.0, 12.0, HARD]),
    flat([-14.0, -19.0, 14.0, 4.0], [3.5, 8.0, 3.5, 3.5]),
];
const RELAY_STAMPS: &[Stamp] = &[flat([-9.0, -9.0, 9.0, 9.0], [6.0; 4])];
const MAST_STAMPS: &[Stamp] = &[flat([-6.0, -6.0, 6.0, 6.0], [6.0; 4])];
const YARD_STAMPS: &[Stamp] = &[flat([-16.0, -11.0, 16.0, 11.0], [6.0; 4])];
const RUIN_STAMPS: &[Stamp] = &[flat([-10.0, -10.0, 10.0, 10.0], [6.0; 4])];
const STONES_STAMPS: &[Stamp] = &[flat([-13.0, -13.0, 13.0, 13.0], [8.0; 4])];

/// A kind's height stamps, applied in order.
pub const fn stamps(kind: LandmarkKind) -> &'static [Stamp] {
    match kind {
        LandmarkKind::Quarry => QUARRY_STAMPS,
        LandmarkKind::Relay => RELAY_STAMPS,
        LandmarkKind::Mast => MAST_STAMPS,
        LandmarkKind::Yard => YARD_STAMPS,
        LandmarkKind::Ruin => RUIN_STAMPS,
        LandmarkKind::Stones => STONES_STAMPS,
        _ => &[],
    }
}

/// How far past the kit's disc a stamp may reach, metres.
pub const STAMP_REACH_M: f32 = 14.0;

/// The landmarks' carve, as a height delta over `g` (the ground the roads
/// and sites have already shaped) at (x, z). Like `terrain::site_stamp` it
/// takes the height and not the seed, so it cannot read the terrain it is
/// stamping, and the landmark solver reads `height` before any of it.
pub fn stamp(marks: &[Landmark], g: f32, x: f32, z: f32) -> f32 {
    let Some(m) = at(marks, x, z, STAMP_REACH_M) else {
        return 0.0;
    };
    let ss = stamps(m.kind);
    if ss.is_empty() {
        return 0.0;
    }
    let (lx, lz) = to_local(m, x, z);
    let mut h = g;
    for s in ss {
        let tx = if lx < s.r[0] {
            (s.r[0] - lx) / s.band[0]
        } else if lx > s.r[2] {
            (lx - s.r[2]) / s.band[2]
        } else {
            0.0
        };
        let tz = if lz < s.r[1] {
            (s.r[1] - lz) / s.band[1]
        } else if lz > s.r[3] {
            (lz - s.r[3]) / s.band[3]
        } else {
            0.0
        };
        let t2 = tx * tx + tz * tz;
        if t2 >= 1.0 {
            continue;
        }
        let t = 1.0 - t2.sqrt();
        let w = t * t * (3.0 - 2.0 * t);
        let target = m.y + s.y;
        let to = if s.fill { h.max(target) } else { target };
        h += (to - h) * w;
    }
    h - g
}

const _: () = {
    // Every stamp inside the cell its landmark owns: `at` finds a landmark by
    // its own cell, so a band reaching past it would be cut off at the edge.
    let kinds = [
        LandmarkKind::Quarry,
        LandmarkKind::Relay,
        LandmarkKind::Mast,
        LandmarkKind::Yard,
        LandmarkKind::Ruin,
        LandmarkKind::Stones,
    ];
    let mut k = 0;
    while k < kinds.len() {
        let ss = stamps(kinds[k]);
        let mut i = 0;
        while i < ss.len() {
            let s = ss[i];
            let (x0, z0) = (s.r[0] - s.band[0], s.r[1] - s.band[1]);
            let (x1, z1) = (s.r[2] + s.band[2], s.r[3] + s.band[3]);
            let reach = LANDMARK_R_M + STAMP_REACH_M;
            assert!(x0 * x0 + z0 * z0 <= reach * reach && x1 * x1 + z1 * z1 <= reach * reach);
            assert!(x0 * x0 + z1 * z1 <= reach * reach && x1 * x1 + z0 * z0 <= reach * reach);
            i += 1;
        }
        k += 1;
    }
    // The disc and its reach fit in the cell's placement margin.
    assert!(LANDMARK_R_M + STAMP_REACH_M < LANDMARK_R_M + 40.0);
};

/// How far a landmark's worked floor reaches past its edge before the wild
/// ground has it back, metres — at most; the edge wanders inside it.
pub const FLOOR_BAND_M: f32 = 4.0;
/// The lattice the floor's edge wanders on, metres.
const FLOOR_EDGE_CELL_M: f32 = 3.0;
const CH_FLOOR_EDGE: u32 = 193;

/// Whether a part is a floor: a slab, a graded yard or old flags laid on
/// the ground, broad and low, that a body walks across rather than around.
pub const fn is_floor(p: &Part) -> bool {
    matches!(p.mat, Mat::Concrete | Mat::Gravel | Mat::Stone)
        && p.b[4] <= 0.5
        && p.b[3] - p.b[0] >= 4.0
        && p.b[5] - p.b[2] >= 4.0
}

/// How much of a landmark's floor the ground at (x, z) is: 1.0 on a floor
/// part, easing to 0.0 outside it across a band that wanders between a
/// metre and [`FLOOR_BAND_M`] — the grass on a slab or a quarry's gravel is
/// grit, not lawn (`terrain::swept_here`), and its edge is not a ruled line.
pub fn floor_sweep(marks: &[Landmark], x: f32, z: f32) -> f32 {
    let Some(m) = at(marks, x, z, FLOOR_BAND_M) else {
        return 0.0;
    };
    let (lx, lz) = to_local(m, x, z);
    let band = FLOOR_BAND_M * (0.25 + 0.75 * edge_noise(m.yaw as u64, x, z));
    let mut best = 0.0f32;
    for part in parts(m.kind) {
        if !is_floor(part) {
            continue;
        }
        let b = part.b;
        let dx = (b[0] - lx).max(lx - b[3]).max(0.0);
        let dz = (b[2] - lz).max(lz - b[5]).max(0.0);
        let d2 = dx * dx + dz * dz;
        if d2 >= band * band {
            continue;
        }
        let t = 1.0 - d2.sqrt() / band;
        best = best.max(t * t * (3.0 - 2.0 * t));
    }
    best
}

/// Smooth value noise in [0, 1] on a [`FLOOR_EDGE_CELL_M`] world lattice.
fn edge_noise(key: u64, x: f32, z: f32) -> f32 {
    let fx = x * (1.0 / FLOOR_EDGE_CELL_M);
    let fz = z * (1.0 / FLOOR_EDGE_CELL_M);
    let (x0, z0) = (floor_i32(fx), floor_i32(fz));
    let (tx, tz) = (fx - x0 as f32, fz - z0 as f32);
    let v =
        |i: i32, j: i32| (cell_hash(key, i, j, CH_FLOOR_EDGE) >> 40) as f32 * (1.0 / 16_777_216.0);
    let (sx, sz) = (tx * tx * (3.0 - 2.0 * tx), tz * tz * (3.0 - 2.0 * tz));
    let a = v(x0, z0) + (v(x0 + 1, z0) - v(x0, z0)) * sx;
    let b = v(x0, z0 + 1) + (v(x0 + 1, z0 + 1) - v(x0, z0 + 1)) * sx;
    a + (b - a) * sz
}

/// The landmark whose disc (padded by `pad`) holds (`x`, `z`), if any. Cells
/// are 512 m and a disc 26 m, so only the point's own cell can.
pub fn at(marks: &[Landmark], x: f32, z: f32, pad: f32) -> Option<&Landmark> {
    let cx = floor_i32(x / LANDMARK_CELL_M);
    let cz = floor_i32(z / LANDMARK_CELL_M);
    if cx < 0 || cz < 0 || cx as usize >= LANDMARK_CELLS || cz as usize >= LANDMARK_CELLS {
        return None;
    }
    let m = &marks[cz as usize * LANDMARK_CELLS + cx as usize];
    near(m, x, z, pad).then_some(m)
}
