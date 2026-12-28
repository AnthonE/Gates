//! The labs under the island (`ARC.md` §2 act IV, "raid the labs under the
//! island"; §5 M3): prefab rooms cut under the landmarks, each entered down
//! a stair from a blockhouse. Every blockhouse's steel door is shut until
//! THE SEVERED GATE opens (`works::gate_open_of`); behind them are crates and
//! what lives down there (`mob::LAB_SLOT0`).
//!
//! **No new mechanism.** The island is a heightfield and a body never
//! stands under it, so a room below the ground is ground carved out of it
//! with a roof over the cut:
//! - **the cut** is a carve over the host's own (`carve`, after
//!   `landmark::stamp` in `terrain::ground`): hard-edged pits ([`Pit`]) and
//!   a level apron for the blockhouse;
//! - **the lid** is the host's own floor (a keep's flags) or a slab of the
//!   lab's; whatever is drawn or routed on the island's surface reads the
//!   ground there as it lay before the cut (`terrain::ground_lid`, [`cut`]);
//! - **the rooms** are `kit.rs` boxes in the host's frame ([`Lab::parts`]),
//!   the collision and the drawing at once. The outer doors share bit
//!   [`LAB_DOOR_BIT`] of the card-door mask; a lab may have an inner door of
//!   its own, its seal, on a bit of its own ([`seal_bit`]). The deep has the
//!   one there is, and nothing but explosives opens it ([`Seal`]);
//! - **the crates** are scatter slots seated on a lab's floor
//!   (`terrain::scatter`), so looting, refills and the wire are every
//!   crate's.
//!
//! A drawn heightfield bends between its 1 m vertices, so each pit's edge
//! dents the ground up to a diagonal (√2 m) outside it and ramps up to one
//! inside it: every wall on a pit's edge is that thick on each side of it,
//! and every lid reaches that far past it.
//!
//! Every number here is a first cut.

use crate::kit::{self, KitMat as M, KitPart, DECOR, NO_DOOR};
use crate::landmark::{self, Landmark, LandmarkKind};
use crate::limits::{MAX_LABS, MAX_LAB_CRATES, MAX_LAB_DWELLERS};
use crate::terrain::{self, Occupant};

/// How far past the host's disc the carve reaches, metres.
pub const REACH_M: f32 = 14.0;

/// The labs' outer doors: kit door `LAB_DOOR` (the card doors' numbering,
/// after theirs), so bit [`LAB_DOOR_BIT`] of the open mask. One bit for
/// every lab: the Gate opens them all.
pub const LAB_DOOR: u8 = crate::monument::CARD_DOORS as u8 + 1;
pub const LAB_DOOR_BIT: u32 = 1 << (LAB_DOOR - 1);
/// A seal's leaf in a lab's own table; [`local_doors`] moves the lab's
/// world bit onto it.
pub const SEAL_DOOR: u8 = LAB_DOOR + 1;
/// The open mask's width: the card doors, the labs' and a seal a lab.
pub const DOOR_BITS: usize = crate::monument::CARD_DOORS + 1 + MAX_LABS;

/// Lab `k`'s seal in the open mask.
pub const fn seal_bit(k: usize) -> u32 {
    1 << (LAB_DOOR as usize + k)
}

/// The world's open mask as lab `k`'s table numbers its doors.
const fn local_doors(k: usize, doors: u32) -> u32 {
    let mut d = doors & LAB_DOOR_BIT;
    if doors & seal_bit(k) != 0 {
        d |= 1 << (SEAL_DOOR - 1);
    }
    d
}

/// One pit: `[x0, z0, x1, z1]` in the host's frame, cut to `y` over its base.
#[derive(Clone, Copy)]
pub struct Pit {
    pub r: [f32; 4],
    pub y: f32,
}

/// A floor a route may walk down there: a rectangle at `y[0]`, or a flight
/// running from `y[0]` at its low z to `y[1]` at its high z.
#[derive(Clone, Copy)]
pub struct Walk {
    pub r: [f32; 4],
    pub y: [f32; 2],
}

/// A container: local (x, floor y, z), where a vault's door faces (a
/// bearing byte, `landmark::vault_face`'s convention), and what it is.
pub type LabCrate = (f32, f32, f32, u8, Occupant);
/// A dweller's home: local (x, floor y, z) and its species.
pub type Dweller = (f32, f32, f32, u8);

/// One prefab.
pub struct Lab {
    /// The kind it is cut under ([`choose`]).
    pub host: LandmarkKind,
    pub parts: &'static [KitPart],
    /// The stair's pit first, then the rooms'.
    pub pits: &'static [Pit],
    /// Its outer door's middle, local (x, z): the blockhouse is
    /// [`shaft`]'s, built from there north.
    pub door: (f32, f32),
    pub walks: &'static [Walk],
    pub crates: &'static [LabCrate],
    pub dwell: &'static [Dweller],
    /// Where its lamps hang, local (x, y, z), and each one's share of a full
    /// lamp, per cent — the client's.
    pub lights: &'static [(f32, f32, f32, u8)],
    /// The seal's leaf, if it has one.
    pub seal: Option<[f32; 6]>,
    /// What the seal keeps shut: local `[x0, y0, z0, x1, y1, z1]`.
    pub vault: [f32; 6],
}

pub const FLOOR_Y: f32 = -8.0;
/// A one-level lab's ceiling (its underside).
pub const CEIL_Y: f32 = -4.3;
const PIT1: f32 = -8.2;

const fn b(x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32, mat: M) -> KitPart {
    KitPart {
        b: [x0, y0, z0, x1, y1, z1],
        mat,
        flags: 0,
        door: NO_DOOR,
    }
}

const fn glow(x0: f32, y: f32, z0: f32, x1: f32, z1: f32) -> KitPart {
    KitPart {
        b: [x0, y - 0.15, z0, x1, y, z1],
        mat: M::Lapis,
        flags: DECOR,
        door: NO_DOOR,
    }
}

const fn leaf(b: [f32; 6], door: u8) -> KitPart {
    KitPart {
        b,
        mat: M::Steel,
        flags: 0,
        door,
    }
}

pub const STEPS: usize = 16;
/// Where the stair's first tread starts, metres north of the outer door.
const STAIR_AT: f32 = 3.0;
/// Parts in [`shaft`].
const SHAFT: usize = 13 + STEPS;
/// `[x0, z0, x1, z1]` from the door's middle: the stair's pit; the landing
/// and the flight, as far as the blockhouse stands over them; the walk up to
/// the doorway; and the pit with the stair's foot in the rooms.
const SHAFT_PIT: [f32; 4] = [-2.7, 1.5, 2.8, 11.5];
const SHAFT_IN: [f32; 4] = [-1.3, 0.0, 1.3, SHAFT_END];
const SHAFT_WALK_UP: [f32; 4] = [-1.3, -5.0, 1.3, 0.0];
const SHAFT_DOWN: [f32; 4] = [-2.7, 0.0, 2.8, 13.0];
/// Where the blockhouse ends: past it, what lies over the stair's foot is
/// the host's floor or the lab's lid.
const SHAFT_END: f32 = 10.2;

/// The blockhouse and the stair under it, from an outer door whose middle
/// is at (`x`, `z`), its walls down to `pit`: sixteen treads, 0.5 m risers on
/// 0.5 m treads, from the landing's 0.1 m sill north to the floor, its foot
/// 11 m in. Its walls stand on the stair pit's edges.
///
/// **The ceilings over a stair are set by the treads, not the reverse**: a
/// head that walked into one would be inside it. `tests/lab.rs` walks every
/// flight, and a jump stops under one (`movement::step_scaled`,
/// `kit::ceiling_local`).
const fn shaft(x: f32, z: f32, pit: f32) -> [KitPart; SHAFT] {
    let mut out = [b(0.0, 0.0, 0.0, 1.0, 1.0, 1.0, M::Concrete); SHAFT];
    // The foot, its ceiling, and the walls either side of it.
    out[0] = b(
        x - 1.3,
        pit,
        z + 11.0,
        x + 1.3,
        FLOOR_Y,
        z + 13.0,
        M::Concrete,
    );
    out[1] = b(
        x - 2.7,
        CEIL_Y,
        z + 10.2,
        x + 2.8,
        -3.4,
        z + 11.5,
        M::Concrete,
    );
    out[2] = b(x - 2.7, pit, z + 10.0, x - 1.3, -3.4, z + 11.5, M::Concrete);
    out[3] = b(x + 1.3, pit, z + 10.0, x + 2.8, -3.4, z + 11.5, M::Concrete);
    // The blockhouse: its walls, its roof, the wall that closes the stair's
    // ceiling, and the landing inside its door.
    out[4] = b(x - 4.2, pit, z, x - 1.3, 3.0, z + 10.0, M::Concrete);
    out[5] = b(x + 1.3, pit, z, x + 4.3, 3.0, z + 10.0, M::Concrete);
    out[6] = b(x - 1.3, 2.6, z, x + 1.3, 3.0, z + 9.7, M::Concrete);
    out[7] = b(x - 1.3, -3.4, z + 9.7, x + 1.3, 3.0, z + 10.2, M::Concrete);
    out[8] = b(x - 1.3, pit, z, x + 1.3, 0.1, z + STAIR_AT, M::Concrete);
    // The door's frame and the door.
    out[9] = b(x - 1.3, 0.1, z, x - 1.15, 2.6, z + 0.6, M::Concrete);
    out[10] = b(x + 1.15, 0.1, z, x + 1.3, 2.6, z + 0.6, M::Concrete);
    out[11] = b(x - 1.15, 2.3, z, x + 1.15, 2.6, z + 0.6, M::Concrete);
    out[12] = leaf([x - 1.15, 0.1, z + 0.15, x + 1.15, 2.3, z + 0.45], LAB_DOOR);
    let mut i = 0;
    while i < STEPS {
        let z0 = z + STAIR_AT + 0.5 * i as f32;
        out[13 + i] = b(
            x - 1.3,
            pit,
            z0,
            x + 1.3,
            0.1 - 0.5 * (i + 1) as f32,
            z0 + 0.5,
            M::Concrete,
        );
        i += 1;
    }
    out
}

/// A shaft's own floors: the landing, the flight and its foot.
const fn shaft_walks(x: f32, z: f32) -> [Walk; 3] {
    [
        Walk {
            r: [x - 1.3, z + STAIR_AT, x + 1.3, z + STAIR_AT + 8.0],
            y: [0.1, -7.9],
        },
        Walk {
            r: [x - 1.3, z, x + 1.3, z + STAIR_AT],
            y: [0.1, 0.1],
        },
        Walk {
            r: [x - 1.3, z + 11.0, x + 1.3, z + 13.0],
            y: [FLOOR_Y, FLOOR_Y],
        },
    ]
}

const fn join<const A: usize, const B: usize, const N: usize>(
    a: [KitPart; A],
    c: [KitPart; B],
) -> [KitPart; N] {
    let mut out = [b(0.0, 0.0, 0.0, 1.0, 1.0, 1.0, M::Concrete); N];
    let mut i = 0;
    while i < A {
        out[i] = a[i];
        i += 1;
    }
    while i < N {
        out[i] = c[i - A];
        i += 1;
    }
    out
}

const fn walks<const B: usize, const N: usize>(a: [Walk; 3], c: [Walk; B]) -> [Walk; N] {
    let mut out = [Walk {
        r: [0.0; 4],
        y: [0.0; 2],
    }; N];
    let mut i = 0;
    while i < N {
        out[i] = if i < 3 { a[i] } else { c[i - 3] };
        i += 1;
    }
    out
}

const fn floor(r: [f32; 4], y: f32) -> Walk {
    Walk { r, y: [y, y] }
}

const fn shaft_pit(x: f32, z: f32, y: f32) -> Pit {
    Pit {
        r: [
            x + SHAFT_PIT[0],
            z + SHAFT_PIT[1],
            x + SHAFT_PIT[2],
            z + SHAFT_PIT[3],
        ],
        y,
    }
}

// ── The rooms: under the keep nearest the island's middle ──────────────────

const ROOMS_DOOR: (f32, f32) = (5.7, -20.0);
const ROOMS_BODY: [KitPart; 18] = [
    b(-7.0, PIT1, -7.0, 7.0, FLOOR_Y, 7.0, M::Concrete),
    b(-8.5, CEIL_Y, -8.5, 8.5, -4.0, 8.5, M::Concrete),
    // The outer walls, 1.5 m inside the pit's edge.
    b(-8.5, PIT1, -8.5, -7.0, CEIL_Y, 8.5, M::Concrete),
    b(-7.0, PIT1, 7.0, 8.5, CEIL_Y, 8.5, M::Concrete),
    b(7.0, PIT1, -8.5, 8.5, CEIL_Y, 7.0, M::Concrete),
    b(-7.0, PIT1, -8.5, 4.4, CEIL_Y, -7.0, M::Concrete),
    // The hall across the south, and the two rooms north of it, each
    // through its own doorway.
    b(-7.0, FLOOR_Y, -1.2, -5.0, CEIL_Y, -0.8, M::Concrete),
    b(-2.6, FLOOR_Y, -1.2, 2.6, CEIL_Y, -0.8, M::Concrete),
    b(5.0, FLOOR_Y, -1.2, 7.0, CEIL_Y, -0.8, M::Concrete),
    b(-0.2, FLOOR_Y, -0.8, 0.2, CEIL_Y, 7.0, M::Concrete),
    // What stands in the hall: a tank in its corner, its pipe and a bench.
    b(-6.6, FLOOR_Y, -6.6, -4.6, -5.6, -4.6, M::Steel),
    b(-5.8, -5.6, -5.8, -5.4, CEIL_Y, -5.4, M::Steel),
    b(-1.2, FLOOR_Y, -6.6, 1.2, -7.1, -5.4, M::Steel),
    // The lapis lines along the ceilings, drawn and never struck.
    glow(-6.8, CEIL_Y, -4.1, 6.8, -3.9),
    glow(-6.8, CEIL_Y, 2.9, -0.4, 3.1),
    glow(0.4, CEIL_Y, 2.9, 6.8, 3.1),
    KEEP_SILLS[0],
    KEEP_SILLS[1],
];
/// Sills over the court pit's dent where a keep's walls are open: the south
/// gate and the east breach (`landmark::RUIN`).
const KEEP_SILLS: [KitPart; 2] = [
    b(-3.0, CEIL_Y, -10.0, 3.0, 0.06, -8.8, M::Sandstone),
    b(8.8, CEIL_Y, -1.5, 10.0, 0.06, 3.5, M::Sandstone),
];
const ROOMS_PARTS: [KitPart; SHAFT + 18] =
    join(shaft(ROOMS_DOOR.0, ROOMS_DOOR.1, PIT1), ROOMS_BODY);
const ROOMS_WALKS: [Walk; 4] = walks(
    shaft_walks(ROOMS_DOOR.0, ROOMS_DOOR.1),
    [floor([-7.0, -7.0, 7.0, 7.0], FLOOR_Y)],
);

// ── The long dark: under a quarry, a corridor there and one back ───────────

const LONG_DOOR: (f32, f32) = (0.5, -25.5);
const LONG_BODY: [KitPart; 22] = [
    b(-10.9, PIT1, -12.5, 10.9, FLOOR_Y, 1.0, M::Concrete),
    b(-12.4, CEIL_Y, -14.0, 12.4, -4.0, 2.5, M::Concrete),
    // The lid, over the pit and its dent: the quarry's floor is only the
    // ground (`landmark::QUARRY`), and the ground is gone.
    b(-13.9, -0.4, -15.5, 13.9, 0.012, 3.95, M::Yard),
    // The outer walls.
    b(-12.4, PIT1, -14.0, -10.9, CEIL_Y, 2.5, M::Concrete),
    b(10.9, PIT1, -14.0, 12.4, CEIL_Y, 2.5, M::Concrete),
    b(-10.9, PIT1, 1.0, 10.9, CEIL_Y, 2.5, M::Concrete),
    b(-10.9, PIT1, -14.0, -0.8, CEIL_Y, -12.5, M::Concrete),
    b(1.8, PIT1, -14.0, 10.9, CEIL_Y, -12.5, M::Concrete),
    // Four cells between the two corridors: the outer two open on both, one
    // of the middle two on each. Every partition is centred on a row of route
    // cells and every jamb stands 0.65 m past the last open one, so a route's
    // corner is never cut into a wall.
    b(-10.9, FLOOR_Y, -9.7, -10.15, CEIL_Y, -9.3, M::Concrete),
    b(-7.85, FLOOR_Y, -9.7, 0.85, CEIL_Y, -9.3, M::Concrete),
    b(3.15, FLOOR_Y, -9.7, 7.85, CEIL_Y, -9.3, M::Concrete),
    b(10.15, FLOOR_Y, -9.7, 10.9, CEIL_Y, -9.3, M::Concrete),
    b(-10.9, FLOOR_Y, -2.7, -10.15, CEIL_Y, -2.3, M::Concrete),
    b(-7.85, FLOOR_Y, -2.7, -4.15, CEIL_Y, -2.3, M::Concrete),
    b(-1.85, FLOOR_Y, -2.7, 7.85, CEIL_Y, -2.3, M::Concrete),
    b(10.15, FLOOR_Y, -2.7, 10.9, CEIL_Y, -2.3, M::Concrete),
    b(-5.7, FLOOR_Y, -9.3, -5.3, CEIL_Y, -2.7, M::Concrete),
    b(-0.7, FLOOR_Y, -9.3, -0.3, CEIL_Y, -2.7, M::Concrete),
    b(5.3, FLOOR_Y, -9.3, 5.7, CEIL_Y, -2.7, M::Concrete),
    // Tables down the middle cells' walls.
    b(-1.7, FLOOR_Y, -8.4, -0.7, -7.1, -5.4, M::Steel),
    b(-0.3, FLOOR_Y, -7.0, 0.7, -7.1, -4.0, M::Steel),
    // One lapis line, over the far corridor.
    glow(-10.6, CEIL_Y, -0.9, 10.6, -0.7),
];
const LONG_PARTS: [KitPart; SHAFT + 22] = join(shaft(LONG_DOOR.0, LONG_DOOR.1, PIT1), LONG_BODY);
const LONG_WALKS: [Walk; 4] = walks(
    shaft_walks(LONG_DOOR.0, LONG_DOOR.1),
    [floor([-10.9, -12.5, 10.9, 1.0], FLOOR_Y)],
);

// ── The deep: under another keep, two levels and an inner room ─────────────

/// The deep's lower floor, its ceiling, and its pit.
pub const DEEP_Y: f32 = -13.0;
const DEEP_CEIL: f32 = -8.6;
const PIT2: f32 = -13.2;
/// The flight between the two: where its first tread starts, local z.
const DOWN_Z0: f32 = -0.6;
const DOWN_STEPS: usize = 10;

const fn down(i: u32) -> KitPart {
    let z0 = DOWN_Z0 + 0.5 * i as f32;
    b(
        -7.0,
        PIT2,
        z0,
        -4.4,
        FLOOR_Y - 0.5 * (i + 1) as f32,
        z0 + 0.5,
        M::Concrete,
    )
}

/// The seal's leaf, in the deep's inner doorway.
pub const SEAL_LEAF: [f32; 6] = [0.3, DEEP_Y, -2.25, 2.7, -10.0, -1.95];
const DEEP_BODY: [KitPart; 39] = [
    // The lower floor, and the upper one with the stairwell's hole in it.
    b(-7.0, PIT2, -7.0, 7.0, DEEP_Y, 7.0, M::Concrete),
    b(-4.4, DEEP_CEIL, -7.0, 7.0, FLOOR_Y, 7.0, M::Concrete),
    b(-7.0, DEEP_CEIL, -7.0, -4.4, FLOOR_Y, DOWN_Z0, M::Concrete),
    b(-7.0, DEEP_CEIL, 3.6, -4.4, CEIL_Y, 7.0, M::Concrete),
    b(-8.5, CEIL_Y, -8.5, 8.5, -4.0, 8.5, M::Concrete),
    // The outer walls, both levels at once.
    b(-8.5, PIT2, -8.5, -7.0, CEIL_Y, 8.5, M::Concrete),
    b(-7.0, PIT2, 7.0, 8.5, CEIL_Y, 8.5, M::Concrete),
    b(7.0, PIT2, -8.5, 8.5, CEIL_Y, 7.0, M::Concrete),
    b(-7.0, PIT2, -8.5, 4.4, CEIL_Y, -7.0, M::Concrete),
    b(4.4, PIT2, -8.5, 7.0, FLOOR_Y, -7.0, M::Concrete),
    // Upper: the hall across the south, the stairwell off its west end and
    // the guard room off its east.
    b(-4.4, FLOOR_Y, -1.2, 2.6, CEIL_Y, -0.8, M::Concrete),
    b(5.0, FLOOR_Y, -1.2, 7.0, CEIL_Y, -0.8, M::Concrete),
    b(-4.4, FLOOR_Y, -0.8, -4.0, CEIL_Y, 7.0, M::Concrete),
    // Lower: the wall beside the flight, open at its foot, and the inner
    // room's, its doorway shut by the seal.
    leaf(SEAL_LEAF, SEAL_DOOR),
    b(-4.4, PIT2, -1.9, -4.0, DEEP_CEIL, 4.4, M::Concrete),
    b(-7.0, PIT2, -2.3, 0.3, DEEP_CEIL, -1.9, M::Concrete),
    b(2.7, PIT2, -2.3, 7.0, DEEP_CEIL, -1.9, M::Concrete),
    b(0.3, -10.0, -2.3, 2.7, DEEP_CEIL, -1.9, M::Concrete),
    // What stands about: a tank in the hall, two in the lower hall.
    b(-1.6, FLOOR_Y, -6.6, 0.4, -5.6, -4.6, M::Steel),
    b(5.0, DEEP_Y, 5.0, 7.0, -10.4, 7.0, M::Steel),
    b(5.4, DEEP_Y, 0.6, 7.0, -11.8, 3.4, M::Steel),
    // The lapis lines.
    glow(-6.8, CEIL_Y, -4.1, 6.8, -3.9),
    glow(-3.8, CEIL_Y, 2.9, 6.8, 3.1),
    glow(-3.8, DEEP_CEIL, 2.4, 6.8, 2.6),
    glow(-6.8, DEEP_CEIL, -4.7, 6.8, -4.5),
    glow(0.1, -9.6, -1.88, 2.9, -1.85),
    KEEP_SILLS[0],
    KEEP_SILLS[1],
    // The rail round the stairwell's hole.
    b(-4.5, FLOOR_Y, DOWN_Z0, -4.4, -7.0, 3.6, M::Steel),
    down(0),
    down(1),
    down(2),
    down(3),
    down(4),
    down(5),
    down(6),
    down(7),
    down(8),
    down(9),
];
const DEEP_PARTS: [KitPart; SHAFT + 39] = join(shaft(ROOMS_DOOR.0, ROOMS_DOOR.1, PIT1), DEEP_BODY);
const DEEP_WALKS: [Walk; 7] = walks(
    shaft_walks(ROOMS_DOOR.0, ROOMS_DOOR.1),
    [
        Walk {
            r: [-7.0, DOWN_Z0, -4.4, DOWN_Z0 + 0.5 * DOWN_STEPS as f32],
            y: [FLOOR_Y, DEEP_Y],
        },
        floor([-7.0, -7.0, 7.0, DOWN_Z0], FLOOR_Y),
        floor([-4.4, DOWN_Z0, 7.0, 7.0], FLOOR_Y),
        floor([-7.0, -7.0, 7.0, 7.0], DEEP_Y),
    ],
);

use crate::mob::{MOB_LURCHER, MOB_STRAY, MOB_WARDEN};

/// Every prefab, one of each on an island that has its host.
pub static LABS: [Lab; MAX_LABS] = [
    Lab {
        host: LandmarkKind::Ruin,
        parts: &ROOMS_PARTS,
        pits: &[
            shaft_pit(ROOMS_DOOR.0, ROOMS_DOOR.1, PIT1),
            Pit {
                r: [-8.5, -8.5, 8.5, 8.5],
                y: PIT1,
            },
        ],
        door: ROOMS_DOOR,
        walks: &ROOMS_WALKS,
        crates: &[
            (-6.0, FLOOR_Y, 6.0, 0, Occupant::EliteCrate),
            (6.0, FLOOR_Y, 6.0, 0, Occupant::EliteCrate),
        ],
        dwell: &[
            (-3.5, FLOOR_Y, -4.0, MOB_STRAY),
            (3.5, FLOOR_Y, -3.5, MOB_STRAY),
            (-3.5, FLOOR_Y, 3.5, MOB_LURCHER),
            (3.5, FLOOR_Y, 3.0, MOB_STRAY),
        ],
        lights: &[
            (0.0, -4.8, -4.0, 100),
            (-3.5, -4.8, 3.5, 100),
            (3.5, -4.8, 3.5, 100),
            (5.7, -2.0, -13.0, 100),
        ],
        seal: None,
        vault: [0.0; 6],
    },
    Lab {
        host: LandmarkKind::Quarry,
        parts: &LONG_PARTS,
        pits: &[
            shaft_pit(LONG_DOOR.0, LONG_DOOR.1, PIT1),
            Pit {
                r: [-12.4, -14.0, 12.4, 2.5],
                y: PIT1,
            },
        ],
        door: LONG_DOOR,
        walks: &LONG_WALKS,
        crates: &[
            (-9.9, FLOOR_Y, -0.3, 0, Occupant::EliteCrate),
            (9.9, FLOOR_Y, -0.3, 0, Occupant::EliteCrate),
        ],
        dwell: &[
            (-4.5, FLOOR_Y, -0.9, MOB_LURCHER),
            (4.5, FLOOR_Y, -0.9, MOB_LURCHER),
            (-9.5, FLOOR_Y, -11.0, MOB_LURCHER),
            (-2.8, FLOOR_Y, -6.0, MOB_LURCHER),
            (2.8, FLOOR_Y, -6.0, MOB_LURCHER),
        ],
        lights: &[(0.5, -2.0, -18.5, 60), (9.6, -4.9, -0.6, 25)],
        seal: None,
        vault: [0.0; 6],
    },
    Lab {
        host: LandmarkKind::Ruin,
        parts: &DEEP_PARTS,
        pits: &[
            shaft_pit(ROOMS_DOOR.0, ROOMS_DOOR.1, PIT1),
            Pit {
                r: [-8.5, -8.5, 8.5, 8.5],
                y: PIT2,
            },
        ],
        door: ROOMS_DOOR,
        walks: &DEEP_WALKS,
        crates: &[
            (6.0, FLOOR_Y, 6.0, 0, Occupant::EliteCrate),
            (-6.4, DEEP_Y, -5.5, 64, Occupant::Vault),
            (6.4, DEEP_Y, -5.5, 0, Occupant::EliteCrate),
        ],
        dwell: &[
            (-3.5, FLOOR_Y, -4.0, MOB_STRAY),
            (1.5, FLOOR_Y, 3.5, MOB_STRAY),
            (3.0, DEEP_Y, 4.5, MOB_STRAY),
            (-2.0, DEEP_Y, 1.0, MOB_LURCHER),
            (0.0, DEEP_Y, -4.8, MOB_WARDEN),
        ],
        lights: &[
            (5.7, -2.0, -13.0, 100),
            (0.0, -4.8, -3.5, 60),
            (-5.7, -9.6, 5.7, 40),
            (1.5, -9.1, -1.2, 100),
            (0.0, -9.1, -4.6, 40),
        ],
        seal: Some(SEAL_LEAF),
        vault: [-7.0, DEEP_Y, -7.0, 7.0, DEEP_CEIL, -2.3],
    },
];

const fn in_rect(r: [f32; 4], x: f32, z: f32, pad: f32) -> bool {
    x >= r[0] - pad && x <= r[2] + pad && z >= r[1] - pad && z <= r[3] + pad
}

impl Lab {
    /// Whether local (x, z) is over one of its pits, padded.
    pub const fn over_pit(&self, lx: f32, lz: f32, pad: f32) -> bool {
        let mut i = 0;
        while i < self.pits.len() {
            if in_rect(self.pits[i].r, lx, lz, pad) {
                return true;
            }
            i += 1;
        }
        false
    }

    /// The lowest base its host may stand on: its deepest pit stays a metre
    /// over the beach, so nothing down there wades or draws the sea.
    pub const fn min_base_y(&self) -> f32 {
        let mut y = 0.0;
        let mut i = 0;
        while i < self.pits.len() {
            if self.pits[i].y < y {
                y = self.pits[i].y;
            }
            i += 1;
        }
        terrain::BEACH_MAX_H + 1.0 - y
    }

    /// Whether the host's container at local (x, z) stays, on the lid over
    /// the pit or beside it: no crate of this lab's can share its scatter
    /// cell at any bearing (a cell holds one occupant, and the lab's is
    /// asked first).
    pub const fn keeps(&self, x: f32, z: f32) -> bool {
        let cell2 = 2.0 * terrain::CELL_SIZE * terrain::CELL_SIZE + 1.0;
        let mut c = 0;
        while c < self.crates.len() {
            let (dx, dz) = (self.crates[c].0 - x, self.crates[c].2 - z);
            if dx * dx + dz * dz <= cell2 {
                return false;
            }
            c += 1;
        }
        true
    }

    /// The level apron in front of and round the blockhouse, and how far it
    /// eases back to the wild past each side: a host's ground falls away up
    /// to `FOOTING_M` round it (`landmark::try_site`), and this keeps that a
    /// walk.
    /// Whether local (`lx`, `lz`) is in `r`, given from the outer door.
    #[inline]
    fn by_door(&self, r: [f32; 4], lx: f32, lz: f32) -> bool {
        in_rect(r, lx - self.door.0, lz - self.door.1, 0.0)
    }

    /// The blockhouse's inside, the stair's shaft under it: local
    /// `[x0, z0, x1, z1]`.
    pub const fn hollow(&self) -> [f32; 4] {
        [
            self.door.0 - 1.3,
            self.door.1,
            self.door.0 + 1.3,
            self.door.1 + 9.7,
        ]
    }

    /// Whether a body at local (`lx`, `lz`), its feet `y` over the base, is
    /// inside the blockhouse or on the stair under it.
    fn in_shaft(&self, lx: f32, y: f32, lz: f32) -> bool {
        let down = (lz - self.door.1 - STAIR_AT).max(0.0);
        self.by_door(SHAFT_IN, lx, lz) && y < 2.1 - down
            || y < BELOW_Y && self.by_door(SHAFT_DOWN, lx, lz)
    }

    const fn apron(&self) -> [f32; 4] {
        [
            self.door.0 - 4.2,
            self.door.1 - 3.0,
            self.door.0 + 4.3,
            self.door.1 + 10.0,
        ]
    }
}

const APRON_BAND_M: f32 = 8.0;
/// Under this over a pit, a body is down in the lab, not on its lid.
const BELOW_Y: f32 = -3.0;
/// How far past a pit's edge nothing grows and no rock face is drawn: the
/// dent and the 5×5 stencil the faces read round it.
const SWEEP_PAD_M: f32 = 2.5;

const _: () = {
    // The wire's door mask fits its byte (`protocol::encode_event_card_doors`).
    assert!(DOOR_BITS <= 8);
    let (mut k, mut n) = (0, 0);
    while k < MAX_LABS {
        n += LAB_DWELLERS[k];
        k += 1;
    }
    assert!(n <= MAX_LAB_DWELLERS);
    // No crate shares another's scatter cell at any bearing.
    let mut k = 0;
    while k < MAX_LABS {
        let c = LABS[k].crates;
        assert!(c.len() <= MAX_LAB_CRATES);
        let mut i = 0;
        while i < c.len() {
            let mut j = 0;
            while j < i {
                let (dx, dz) = (c[i].0 - c[j].0, c[i].2 - c[j].2);
                assert!(dx * dx + dz * dz > 2.0 * terrain::CELL_SIZE * terrain::CELL_SIZE + 1.0);
                j += 1;
            }
            i += 1;
        }
        k += 1;
    }
    let r = landmark::LANDMARK_R_M;
    let reach = r + REACH_M;
    // The carve is looked up inside the landmark's own cell.
    assert!(reach < landmark::LANDMARK_R_M + 40.0);
};

/// The lab cut under `m`, if one is.
#[inline]
pub fn of(m: &Landmark) -> Option<(usize, &'static Lab)> {
    let k = (m.lab as usize).checked_sub(1)?;
    Some((k, LABS.get(k)?))
}

/// Mark each prefab's host among `marks`, one of its kind that stands high
/// enough for it: the first takes the one nearest the island's middle, and
/// each after it the one farthest from every host already taken, so they lie
/// across the island. A prefab with none is not on this island. Called once,
/// from `terrain::haven`, after the landmarks.
pub fn choose(marks: &mut [Landmark]) {
    let mid = terrain::ISLAND_SIZE * 0.5;
    let d2 = |m: &Landmark, x: f32, z: f32| (m.x - x) * (m.x - x) + (m.z - z) * (m.z - z);
    for (k, lab) in LABS.iter().enumerate() {
        let mut pick: Option<(f32, usize)> = None;
        for (i, m) in marks.iter().enumerate() {
            if !m.live || m.lab != 0 || m.kind != lab.host || m.y < lab.min_base_y() {
                continue;
            }
            let near = marks
                .iter()
                .filter(|o| o.live && o.lab != 0)
                .map(|o| d2(m, o.x, o.z))
                .reduce(f32::min);
            let score = near.unwrap_or(-d2(m, mid, mid));
            if pick.is_none_or(|p| score > p.0) {
                pick = Some((score, i));
            }
        }
        let Some((_, i)) = pick else { continue };
        let m = &mut marks[i];
        m.lab = k as u8 + 1;
        // A quarter turn, the town's and the ziggurat's reason: its corridors
        // run with the route grid and a body slides along its walls. The host
        // was sited on a disc, so it stands as well at any bearing.
        m.yaw = m.yaw.wrapping_add(32) & 0xC0;
        // And whole metres, so every island's walls fall the same way on the
        // route grid's 1 m cells: four cases a prefab to prove, not one a
        // seed.
        m.x = crate::fmath::floor_i32(m.x) as f32;
        m.z = crate::fmath::floor_i32(m.z) as f32;
    }
}

/// Lab `k`'s host, if this island has it.
pub fn host(marks: &[Landmark], k: usize) -> Option<&Landmark> {
    marks.iter().find(|m| m.live && m.lab as usize == k + 1)
}

/// The lab whose host's disc, padded by `pad`, holds (`x`, `z`), its host,
/// its index and the point in the host's frame.
#[inline]
fn at(
    marks: &[Landmark],
    x: f32,
    z: f32,
    pad: f32,
) -> Option<(&Landmark, usize, &'static Lab, f32, f32)> {
    let m = landmark::at(marks, x, z, pad)?;
    let (k, lab) = of(m)?;
    let (lx, lz) = landmark::to_local(m, x, z);
    Some((m, k, lab, lx, lz))
}

/// The labs' carve as a height delta over `g` (the ground the roads, the
/// sites and the host's own stamps already shaped): the pits, hard-edged,
/// and the blockhouse's level apron. `0.0` off them, so `terrain::ground`
/// keeps its bits everywhere else.
pub fn carve(marks: &[Landmark], g: f32, x: f32, z: f32) -> f32 {
    let Some((m, _, lab, lx, lz)) = at(marks, x, z, REACH_M) else {
        return 0.0;
    };
    for p in lab.pits {
        if in_rect(p.r, lx, lz, 0.0) {
            return (m.y + p.y) - g;
        }
    }
    let a = lab.apron();
    let tx = if lx < a[0] {
        (a[0] - lx) / APRON_BAND_M
    } else if lx > a[2] {
        (lx - a[2]) / APRON_BAND_M
    } else {
        0.0
    };
    let tz = if lz < a[1] {
        (a[1] - lz) / APRON_BAND_M
    } else if lz > a[3] {
        (lz - a[3]) / APRON_BAND_M
    } else {
        0.0
    };
    let t2 = tx * tx + tz * tz;
    if t2 >= 1.0 {
        return 0.0;
    }
    let t = 1.0 - t2.sqrt();
    let w = t * t * (3.0 - 2.0 * t);
    (m.y - g) * w
}

/// The ground over a pit as it lay before the cut, `None` off the pits:
/// its host's base, which the host's stamp and the apron levelled it to.
/// `pad` takes in the dent a coarser lattice draws round the edge.
#[inline]
pub fn lid(marks: &[Landmark], x: f32, z: f32, pad: f32) -> Option<f32> {
    let (m, _, lab, lx, lz) = at(marks, x, z, 0.0)?;
    lab.over_pit(lx, lz, pad).then_some(m.y)
}

/// 1.0 over the pits and a pad round them, else 0.0: nothing grows down
/// there, and no rock face is drawn on a pit's wall (`face::cliff_relief`,
/// `cliff::open_ground`).
pub fn sweep(marks: &[Landmark], x: f32, z: f32) -> f32 {
    match at(marks, x, z, REACH_M) {
        Some((_, _, lab, lx, lz)) if lab.over_pit(lx, lz, SWEEP_PAD_M) => 1.0,
        _ => 0.0,
    }
}

/// Whether local (`lx`, `lz`) of host `m` is over its stair: the host's own
/// floor gives way there (`landmark::blocks`, `landmark::ground`).
#[inline]
pub fn over_stair(m: &Landmark, lx: f32, lz: f32) -> bool {
    of(m).is_some_and(|(_, lab)| in_rect(lab.pits[0].r, lx, lz, 0.0))
}

/// Whether a lab's boxes stop a volume (`landmark::blocks`'s shape), its
/// doors as `doors` has them.
#[allow(clippy::too_many_arguments)]
pub fn blocks(marks: &[Landmark], doors: u32, x: f32, z: f32, feet: f32, r: f32, h: f32) -> bool {
    let Some((m, k, lab, lx, lz)) = at(marks, x, z, r) else {
        return false;
    };
    kit::blocks_local(lab.parts, m.y, local_doors(k, doors), lx, lz, feet, r, h)
}

/// How far apart [`walled`] samples its line, metres: under half the
/// thinnest wall (0.4 m), so no sample steps over one.
const WALL_SAMPLE_M: f32 = 0.15;
/// The most samples [`walled`] takes: a bite's reach and some.
const WALL_SAMPLES: usize = 32;

/// Whether a lab wall (or a shut door) stands on the planar line from
/// (`x0`, `z0`) to (`x1`, `z1`) for a body with its feet at `feet`: a point
/// walk at [`WALL_SAMPLE_M`], so a bite never crosses a partition. A tread
/// within a step of `feet` is floor, not wall (`kit::blocks_local`).
#[allow(clippy::too_many_arguments)]
pub fn walled(
    marks: &[Landmark],
    doors: u32,
    x0: f32,
    z0: f32,
    x1: f32,
    z1: f32,
    feet: f32,
) -> bool {
    let (dx, dz) = (x1 - x0, z1 - z0);
    let len = (dx * dx + dz * dz).sqrt();
    if at(marks, x0, z0, len + 1.0).is_none() {
        return false;
    }
    let n = ((len / WALL_SAMPLE_M) as usize + 1).min(WALL_SAMPLES);
    let h = crate::collide::CAPSULE_HEIGHT_M;
    (1..n).any(|k| {
        let t = k as f32 / n as f32;
        blocks(
            marks,
            doors,
            x0 + dx * t,
            z0 + dz * t,
            feet,
            crate::ranged::ARROW_R_M,
            h,
        )
    })
}

/// The highest lab surface within a step of `feet` under a disc of radius
/// `r` at (`x`, `z`) — `kit::ground_local`'s footprint.
pub fn ground(marks: &[Landmark], doors: u32, x: f32, z: f32, feet: f32, r: f32) -> f32 {
    let Some((m, k, lab, lx, lz)) = at(marks, x, z, r) else {
        return crate::collide::NO_SURFACE;
    };
    kit::ground_local(lab.parts, m.y, local_doors(k, doors), lx, lz, feet, r)
}

/// The lowest lab underside at or over `head` above a disc of radius `r` —
/// `kit::ceiling_local`'s footprint.
pub fn ceiling(marks: &[Landmark], doors: u32, x: f32, z: f32, head: f32, r: f32) -> f32 {
    let Some((m, k, lab, lx, lz)) = at(marks, x, z, r) else {
        return kit::NO_CEILING;
    };
    kit::ceiling_local(lab.parts, m.y, local_doors(k, doors), lx, lz, head, r)
}

/// Whether a lab's ceiling or its blockhouse's roof keeps the rain off.
pub fn roofed(marks: &[Landmark], x: f32, z: f32, feet: f32) -> bool {
    at(marks, x, z, 0.0)
        .is_some_and(|(m, _, lab, lx, lz)| kit::roofed_local(lab.parts, m.y, lx, lz, feet))
}

// ── Above and below ────────────────────────────────────────────────────────

/// Where a point is as far as sight and hearing go ([`layer`]): the open
/// island…
pub const OPEN: u8 = 0;
/// …a lab's rooms (odd), or its stair, its blockhouse and the walk up to
/// the doorway (even), which see both ways.
pub const fn under(k: usize) -> u8 {
    1 + 2 * k as u8
}

/// The lab a [`layer`] is in, stair and all.
pub const fn lab_of(layer: u8) -> Option<usize> {
    if layer == OPEN {
        None
    } else {
        Some((layer as usize - 1) / 2)
    }
}

/// Whether the point (`x`, `z`) lies over lab `k`'s rooms or its stair.
pub fn over(marks: &[Landmark], k: usize, x: f32, z: f32) -> bool {
    at(marks, x, z, 0.0).is_some_and(|(_, j, lab, lx, lz)| j == k && lab.over_pit(lx, lz, 0.0))
}

/// The layer of a body with its feet at (`x`, `y`, `z`).
pub fn layer(marks: &[Landmark], x: f32, y: f32, z: f32) -> u8 {
    let Some((m, k, lab, lx, lz)) = at(marks, x, z, 0.0) else {
        return OPEN;
    };
    let y = y - m.y;
    if lab.in_shaft(lx, y, lz) || y < 2.1 && lab.by_door(SHAFT_WALK_UP, lx, lz) {
        return under(k) + 1;
    }
    if y < BELOW_Y && lab.over_pit(lx, lz, 0.0) {
        return under(k);
    }
    OPEN
}

/// Whether a body with its feet at (`x`, `y`, `z`) is in a lab, or in the
/// blockhouse over its stair: where a route is walked under the lid.
pub fn inside(marks: &[Landmark], x: f32, y: f32, z: f32) -> bool {
    lab_at(marks, x, y, z).is_some()
}

/// Whether such a body is in lab `k`: behind its door, so nobody waiting
/// outside a shut one is. What its dwellers hear, and hatch out of sight of.
pub fn within(marks: &[Landmark], k: usize, x: f32, y: f32, z: f32) -> bool {
    lab_at(marks, x, y, z) == Some(k)
}

/// The lab a body with its feet at (`x`, `y`, `z`) is in, its blockhouse
/// included and the walk up to it not.
fn lab_at(marks: &[Landmark], x: f32, y: f32, z: f32) -> Option<usize> {
    let (m, k, lab, lx, lz) = at(marks, x, z, 0.0)?;
    let y = y - m.y;
    (lab.in_shaft(lx, y, lz) || y < BELOW_Y && lab.over_pit(lx, lz, 0.0)).then_some(k)
}

/// How far down a lab a point is, 0 on the open island to 1 in the rooms:
/// all of it three metres under the host's floor, so it closes over whoever
/// walks down the stair. What the sky's light and sound are shut out by.
pub fn depth(marks: &[Landmark], x: f32, y: f32, z: f32) -> f32 {
    match at(marks, x, z, 0.0) {
        Some((m, _, lab, lx, lz)) if lab.over_pit(lx, lz, 0.0) => ((m.y - y) / 3.0).clamp(0.0, 1.0),
        _ => 0.0,
    }
}

/// How much of a lab's stair someone standing at (`x`, `y`, `z`) looks down,
/// `0..=1`: all of it from inside the blockhouse, and less over
/// [`STAIR_SEEN_M`] outside a doorway that stands open.
pub fn stair_seen(marks: &[Landmark], doors: u32, x: f32, y: f32, z: f32) -> f32 {
    let Some((m, _, lab, lx, lz)) = at(marks, x, z, 0.0) else {
        return 0.0;
    };
    let (y, dz) = (y - m.y, lz - lab.door.1);
    if lab.in_shaft(lx, y, lz) {
        return 1.0;
    }
    if doors & LAB_DOOR_BIT == 0 || dz > 0.0 {
        return 0.0;
    }
    let dx = (crate::fmath::fabs(lx - lab.door.0) - 1.3).max(0.0);
    (1.0 - (dx * dx + dz * dz).sqrt() / STAIR_SEEN_M).max(0.0)
}

/// How far out of an open doorway its stair is still seen lit, metres.
const STAIR_SEEN_M: f32 = 8.0;

/// Whether two layers have rock between them: one in a lab's rooms, the
/// other on the island over it (or in another lab's).
pub const fn apart(a: u8, b: u8) -> bool {
    a != b && (a & 1 == 1 || b & 1 == 1) && (a & 1 == 1 || a == OPEN) && (b & 1 == 1 || b == OPEN)
}

/// What a route finds over a lab's pits ([`crate::nav`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cut {
    /// The island's surface as it lay: the lid, at this height.
    Lid(f32),
    /// A floor or a tread down there, about this high.
    Floor(f32),
    /// Rock, or a stair a surface route does not take.
    Solid,
}

/// The cell at (`x`, `z`) for a route on the island's surface, or `below`
/// it with its body's feet at `ref_y`. `None` off the pits: the ground is
/// the ground.
pub fn cut(marks: &[Landmark], x: f32, z: f32, below: bool, ref_y: f32) -> Option<Cut> {
    let (m, _, lab, lx, lz) = at(marks, x, z, 0.0)?;
    if !below {
        let stair = in_rect(lab.pits[0].r, lx, lz, 0.0) && lz < lab.door.1 + SHAFT_END;
        // The dent a cell's four corners read round an edge is lid too.
        return if stair {
            Some(Cut::Solid)
        } else {
            lab.over_pit(lx, lz, 1.0).then_some(Cut::Lid(m.y))
        };
    }
    if !lab.by_door(SHAFT_IN, lx, lz) && !lab.over_pit(lx, lz, 0.0) {
        return None;
    }
    let mut best: Option<(f32, f32)> = None;
    for w in lab.walks {
        if !in_rect(w.r, lx, lz, 0.0) {
            continue;
        }
        if w.y[0] != w.y[1] {
            // A flight, wherever it is: nothing else is walked there.
            let t = (lz - w.r[1]) / (w.r[3] - w.r[1]);
            return Some(Cut::Floor(m.y + w.y[0] + (w.y[1] - w.y[0]) * t));
        }
        let y = m.y + w.y[0];
        let d = crate::fmath::fabs(y - ref_y);
        if best.is_none_or(|b| d < b.0) {
            best = Some((d, y));
        }
    }
    Some(best.map_or(Cut::Solid, |b| Cut::Floor(b.1)))
}

/// Whether (`x`, `z`) is in a lab's blockhouse: a goal a surface route goes
/// in, and down, to.
pub fn stair_at(marks: &[Landmark], x: f32, z: f32) -> bool {
    at(marks, x, z, 0.0).is_some_and(|(_, _, lab, lx, lz)| lab.by_door(SHAFT_IN, lx, lz))
}

// ── The crates, the dwellers and the doors ─────────────────────────────────

/// Crate `c` of the lab under `m` in world space:
/// `(x, y, z, yaw, occupant)`, seated on its floor.
pub fn crate_world(m: &Landmark, c: usize) -> Option<(f32, f32, f32, u8, Occupant)> {
    let (_, lab) = of(m)?;
    let &(x, y, z, face, occ) = lab.crates.get(c)?;
    let (wx, wz) = landmark::to_world(m, x, z);
    let turn = if matches!(occ, Occupant::Vault) {
        face
    } else {
        (c as u8).wrapping_mul(64).wrapping_add(32)
    };
    Some((wx, m.y + y, wz, m.yaw.wrapping_add(turn), occ))
}

/// Dweller `i` of the labs' block (`mob::LAB_SLOT0 + i`): its lab, its
/// species, and its place in that lab's table. Pure in the slot.
pub const fn dweller(i: usize) -> Option<(usize, usize, u8)> {
    let mut k = 0;
    let mut n = i;
    while k < MAX_LABS {
        let len = LAB_DWELLERS[k];
        if n < len {
            return Some((k, n, DWELLER_KINDS[k][n]));
        }
        n -= len;
        k += 1;
    }
    None
}

/// The dweller that keeps lab `k`'s seal (its warden), by its place in the
/// labs' block.
pub fn keeper(k: usize) -> Option<usize> {
    (0..MAX_LAB_DWELLERS).find(|&i| dweller(i).is_some_and(|d| d.0 == k && d.2 == MOB_WARDEN))
}

/// Dwellers a lab, and their species, as consts, since `mob::kind_of` is
/// one: `Lab::dwell` again, which `tests/lab.rs` holds them to.
const LAB_DWELLERS: [usize; MAX_LABS] = [4, 5, 5];
const DWELLER_KINDS: [[u8; 5]; MAX_LABS] = [
    [MOB_STRAY, MOB_STRAY, MOB_LURCHER, MOB_STRAY, MOB_STRAY],
    [MOB_LURCHER; 5],
    [MOB_STRAY, MOB_STRAY, MOB_STRAY, MOB_LURCHER, MOB_WARDEN],
];

/// Dweller `i`'s home in world space, feet and all, if its lab is here.
pub fn dweller_home(marks: &[Landmark], i: usize) -> Option<(f32, f32, f32)> {
    let (k, n, _) = dweller(i)?;
    let m = host(marks, k)?;
    let &(x, y, z, _) = LABS[k].dwell.get(n)?;
    let (wx, wz) = landmark::to_world(m, x, z);
    Some((wx, m.y + y, wz))
}

/// How far from its home a dweller goes, centimetres: its lab and the
/// stair, from any room.
pub const LEASH_CM: i64 = 2_400;

// ── The seal ───────────────────────────────────────────────────────────────

/// One lab's seal as the world keeps it: what explosives have taken off it,
/// when they last did, and until when it stands open. All zero is a whole,
/// shut door.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seal {
    pub dmg: u16,
    pub hurt_at: u64,
    /// The tick it shuts on; 0 while it is shut.
    pub open_until: u64,
}

pub const SEAL_BYTES: usize = 2 + 8 + 8;

/// How long past its time a seal waits for whoever is awake behind it. No
/// longer: the crates in there refill, and a breach pays for one of them.
pub const SEAL_GRACE_TICKS: u64 = 60 * crate::limits::TICK_HZ as u64;

impl Seal {
    pub fn to_bytes(&self) -> [u8; SEAL_BYTES] {
        let mut b = [0u8; SEAL_BYTES];
        b[0..2].copy_from_slice(&self.dmg.to_le_bytes());
        b[2..10].copy_from_slice(&self.hurt_at.to_le_bytes());
        b[10..18].copy_from_slice(&self.open_until.to_le_bytes());
        b
    }

    pub fn from_bytes(b: &[u8; SEAL_BYTES]) -> Self {
        let u64_at = |i: usize| {
            let mut w = [0u8; 8];
            w.copy_from_slice(&b[i..i + 8]);
            u64::from_le_bytes(w)
        };
        Self {
            dmg: u16::from_le_bytes([b[0], b[1]]),
            hurt_at: u64_at(2),
            open_until: u64_at(10),
        }
    }
}

/// What a seal costs and how long a breach lasts (`content/arc.toml`
/// `[seal]`, baked).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SealDef {
    /// Structure damage that opens it. Zero is a door nothing opens.
    pub hp: u16,
    /// How long it then stands open…
    pub open_ticks: u32,
    /// …and how long after the last hit damage short of that is gone.
    pub mend_ticks: u32,
}

impl SealDef {
    pub const INERT: Self = Self {
        hp: 0,
        open_ticks: 0,
        mend_ticks: 0,
    };
}

/// Lab `k`'s seal as an address a charge is planted at: a deploy's in the
/// corner of the build grid, which is sea, so no deployable has it.
pub const fn seal_addr(k: usize) -> (u16, u16, u8, u8) {
    (1 + k as u16, 0, 0, SEAL_LOC)
}
const SEAL_LOC: u8 = 15;

/// The lab whose seal an address names, if it names one.
pub fn seal_of(deploy: bool, (cx, cz, level, loc): (u16, u16, u8, u8)) -> Option<usize> {
    let k = (cx as usize).wrapping_sub(1);
    (deploy && (cz, level, loc) == (0, 0, SEAL_LOC))
        .then(|| LABS.get(k)?.seal.map(|_| k))
        .flatten()
}

/// Where a seal's leaf stands, world space: its middle on the plane, the
/// floor under it, and which way is out of what it keeps (a unit vector).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SealAt {
    pub x: f32,
    pub z: f32,
    pub floor_y: f32,
    pub out: (f32, f32),
}

impl SealAt {
    /// The point `out_m` off the leaf's middle on the outer side, `up` over
    /// the floor.
    pub fn off(&self, out_m: f32, up: f32) -> (f32, f32, f32) {
        (
            self.x + self.out.0 * out_m,
            self.floor_y + up,
            self.z + self.out.1 * out_m,
        )
    }
}

/// How far off its middle the leaf's outer face is reached for, metres.
pub const SEAL_FACE_M: f32 = 0.45;

/// Lab `k`'s seal, if the island has the lab and the lab a seal. Every leaf
/// is thin along local z.
pub fn seal_at(marks: &[Landmark], k: usize) -> Option<SealAt> {
    let lab = LABS.get(k)?;
    let (m, b, v) = (host(marks, k)?, lab.seal?, lab.vault);
    let (lx, lz) = ((b[0] + b[3]) * 0.5, (b[2] + b[5]) * 0.5);
    let side = if lz > (v[2] + v[5]) * 0.5 { 1.0 } else { -1.0 };
    let (x, z) = landmark::to_world(m, lx, lz);
    let (ox, oz) = landmark::to_world(m, lx, lz + side);
    Some(SealAt {
        x,
        z,
        floor_y: m.y + b[1],
        out: (ox - x, oz - z),
    })
}

/// How far a point is from lab `k`'s leaf, metres.
pub fn seal_dist(marks: &[Landmark], k: usize, x: f32, y: f32, z: f32) -> Option<f32> {
    let (m, b) = (host(marks, k)?, LABS.get(k)?.seal?);
    let (lx, lz) = landmark::to_local(m, x, z);
    let p = [lx, y - m.y, lz];
    let mut d2 = 0.0;
    for i in 0..3 {
        let d = p[i] - p[i].clamp(b[i], b[i + 3]);
        d2 += d * d;
    }
    Some(d2.sqrt())
}

/// Whether a body with its feet at (`x`, `y`, `z`) is in what lab `k`'s seal
/// keeps, its doorway not included.
pub fn in_vault(marks: &[Landmark], k: usize, x: f32, y: f32, z: f32) -> bool {
    let (Some(m), Some(lab)) = (host(marks, k), LABS.get(k)) else {
        return false;
    };
    let (lx, lz) = landmark::to_local(m, x, z);
    let (v, y) = (lab.vault, y - m.y);
    lab.seal.is_some()
        && (v[0]..=v[3]).contains(&lx)
        && (v[1] - 0.5..=v[4]).contains(&y)
        && (v[2]..=v[5]).contains(&lz)
}

/// The labs' bit of the open mask: their doors stand open while THE SEVERED
/// GATE does (`works::gate_open_of`), the rule the vaults open by.
pub const fn door_bits(gate_open: bool) -> u32 {
    if gate_open {
        LAB_DOOR_BIT
    } else {
        0
    }
}
