//! Deployables + the hearth (DESIGN.md §2, M1): placeable entities baked
//! from `content/deployables.toml`, the hearth's building-privilege claim,
//! and the upkeep/decay sweep that makes the map heal itself. Pure and
//! fixed-capacity like the other verbs: content reaches the sim only as
//! the baked `DeployContent` table, the inert `EMPTY` default makes every
//! request refuse, and `probe_fixture()` is the synthetic table for the
//! parity/replay/alloc gates.
//!
//! Model v0 (proposed defaults, DECISIONS.md §open "deployables v0" and
//! "upkeep/decay v0"):
//! - A deployable occupies one grid address — body deploys at
//!   (cell, level, LOC_PLANE), doors at a doorway's edge address. Placing
//!   consumes one unit of the deployable's own item.
//! - Placement class (schema order): `ground` = level 0 on buildable
//!   terrain with no plane piece; `foundation` = on a plane piece at the
//!   level; `doorway` = in a doorway edge piece; `any` = foundation, else
//!   ground.
//! - A **hearth** claims building privilege over its base's own volume
//!   (`claim.rs`, privilege v1): piece and deployable placement inside a
//!   *foreign* claim refuses (`REFUSE_B_CLAIM` / `REFUSE_D_CLAIM`). No
//!   hearth may be placed inside any claim, own included.
//! - **Upkeep**: every `UPKEEP_PERIOD_TICKS`, each placed piece charges
//!   `ceil(cost × upkeep_pct_per_day / 100 / 24)` per cost row from the
//!   first hearth (list order) whose claim volume covers it and can pay
//!   that row — the **same shape the build verbs answer to**, read from
//!   `claim::ClaimCache` because the sweep runs per tick where the walk
//!   runs per keypress. Unpaid rows **decay** the piece by its
//!   material's ladder rate (flat `DECAY_PCT_PER_PERIOD` when no ladder
//!   is priced); at 0 hp the piece is removed, and any deployable at the
//!   removed piece's exact address goes with it.
//! - Deployables charge nothing: covered by any hearth with stock, they
//!   are free; uncovered, they decay on the same cadence (the map sheds
//!   its litter). An empty hearth does not cover itself.
//! - The **feed** action moves up to `FEED_CHUNK` units per upkeep
//!   material per press from the feeder's inventory into a hearth in
//!   reach (any hearth — feeding is a gift, only placement is owner-
//!   gated), capped at `STOCK_MAX` per material. Withdrawal waits for the
//!   container UI; stock readback rides the feed ack only.
//!
//! - **Doors** (door v0, DECISIONS.md §open): a door places **closed**
//!   and seals its doorway (collide.rs shut bits — the store keeps them
//!   in lockstep exactly like the piece store keeps its masks). The
//!   **use** action toggles it open/closed for any player within build
//!   reach — subject to the lock below. EV_DOOR announces the new state
//!   for the wire; removal (decay, or the doorway decaying under it)
//!   clears the shut bit with the record. The state is absolute on the
//!   wire, never a delta, so the client that toggled optimistically
//!   (NETCODE.md §6.1) is confirmed or corrected by the same event.
//! - **Locks** (lock v1, DECISIONS.md §open, `reference/DOORS.md` §9): a
//!   door places **bare** — no lock, workable by anyone in reach — and
//!   security is a **code lock**, an item somebody crafted and bolted on
//!   (`ARCH_LOCK`, placement class `door`). The lock and everything it
//!   remembers live in `lock.rs`'s dense store, keyed by the door's own
//!   address exactly as a hearth's stock and a box's contents are keyed by
//!   theirs; `DeployRec::locked` survives as a **mirror** of that store's
//!   verdict, which is what keeps the wire, the client and EV_DOOR
//!   unchanged from lock v0. The **lock** action carries an op and a
//!   four-digit code (`deploy::ACCESS_OP_*`) and is absolute rather than a
//!   toggle, for lock v0's reason: two presses racing must agree on the
//!   result, not swap it. Locking never moves the leaf.
//!
//!   A **box takes the same lock** (`DOORS.md` §9.8): [`lockable`] names
//!   the two archetypes, the box's lid asks `Locks::passes` where the
//!   door's leaf does (`world.rs`'s move verb, the box's only open path),
//!   and the refusal is the door's own `REFUSE_D_OWNER` — *this lock does
//!   not know you* is one sentence whichever thing refused it.
//!
//!   This retires lock v0's "a door places locked to its placer". That
//!   rule made the door free and the security free; the reference makes
//!   the door free and charges for the security, and an unlocked door
//!   stops being a state a player chooses and becomes the state of a door
//!   nobody has paid for yet (`DOORS.md` §9.2).
//!
//! Not in this slice (documented, not forgotten): no support cascade when
//! a piece decays away (floating pieces keep decaying on their own if
//! unpaid), and no **key** lock, which is blocked on per-item instance
//! data our `ItemStack` has no room for and is the system the reference
//! itself gave up on (§9.7).

use crate::build::{
    BuildContent, Pieces, BUILD_CELL_M, LEVEL_H_M, LOC_DIAG_A, LOC_DIAG_B, LOC_EDGE_XLO,
    LOC_EDGE_ZLO, LOC_PLANE, SHAPE_DOORWAY, SHAPE_FRAME, SHAPE_WINDOW,
};
use crate::collide::{ColIndex, SolidPose};
use crate::craft::{inv_count, inv_take};
use crate::footprint::{Pose, Rect};
use crate::gather::{GatherContent, ItemStack};
use crate::limits::{
    BOX_SLOTS, BOX_SMALL_SLOTS, HEARTH_CREW_CAP, HEARTH_STOCK_ROWS, INV_SLOTS, MAX_BOXES,
    MAX_BOXES_PER_OWNER, MAX_BOX_SPILL_PER_TICK, MAX_BUILD_COORD, MAX_BUILD_SOCKETS, MAX_DEPLOYS,
    MAX_DEPLOY_COSTS, MAX_DEPLOY_DEFS, MAX_GRIEF_PER_TICK, MAX_HEARTHS, MAX_HEARTHS_PER_OWNER,
    MAX_LOCKS, MAX_POWER_NODES_PER_OWNER, MAX_TURRETS_PER_OWNER, STATION_SLOTS, UPKEEP_STEPS,
    UPKEEP_SWEEP_PER_TICK,
};
use crate::lock::{self, LockRec, Locks, Outcome};
use crate::roster::{Added, Roster};
use crate::terrain;
use crate::world::{
    EventQueue, Player, EV_AUTH, EV_DEPLOY_PLACED, EV_DEPLOY_REFUSED, EV_DEPLOY_REMOVED, EV_DOOR,
    EV_HEALTH, EV_KNOCK, EV_PIECE_REMOVED, EV_STOCK, EV_STRUCT_HIT, STRUCT_DEPLOY_BIT,
};

/// Archetype codes (schema order: CONTENT.md §1 deployable).
pub const ARCH_BAG: u8 = 0;
pub const ARCH_HEARTH: u8 = 1;
pub const ARCH_BOX: u8 = 2;
pub const ARCH_FIRE: u8 = 3;
pub const ARCH_FURNACE: u8 = 4;
pub const ARCH_WORKBENCH: u8 = 5;
pub const ARCH_DOOR: u8 = 6;
/// A code lock (lock v1). The one archetype that does **not** become a
/// `DeployRec`: it bolts onto a door's address and lives in `lock.rs`'s
/// store, because the reference's lock is a separate entity parented to
/// the door and ours has to be a separate record for the same reason —
/// `DeployRec` is what the wire mirrors, and a code, two lists and two
/// timers may not ride on it.
pub const ARCH_LOCK: u8 = 7;
/// The recycler (recycler v0) — a container that converts without burning.
/// It is an oven in every way but the fuel: `oven.rs` holds the state, the
/// same sweep advances it, and what separates it from a furnace is which
/// `cooking.toml` rows name it. The one mechanism it does not share is the
/// burn — a recycler lights on a press and spends nothing to run.
///
/// **The ninth archetype, and that was not free.** Three bits held exactly
/// eight, so this const cost `ARCH_BITS` a widening to four and `PROTO_VER`
/// a turn with every golden regenerated in the same commit (wall 6). The
/// gate that says so is `every_domain_fits_its_wire_field`, and it is why
/// the tenth archetype is cheap and the seventeenth is not.
pub const ARCH_RECYCLER: u8 = 8;
/// A research table (research v0) — **a container since research table
/// v1** (2026-09-23). v0 made it a station checked by proximity, the sample
/// taken out of the hand; the operator's *"Timed research table"* made it
/// the reference's two-slot box, so it holds items like a fire does, mints
/// a box record and an oven state (`holds_items`), and `research.rs` runs
/// its clock on the ovens' stride. What it does not do is convert: its
/// state's `arch` keeps `oven::sweep` away, and `research::table_sweep` is
/// the only thing that advances it.
///
/// The tenth archetype, and free — `ARCH_BITS` widened to four for the
/// recycler one commit earlier and holds sixteen. That is what the
/// recycler's price bought.
pub const ARCH_RESEARCH: u8 = 9;
/// Workbench level 2 — the bench ladder's second rung (bench ladder v0,
/// the pre-Oct-2025 scrap-era shape, operator 2026-08-15). Its own
/// archetype rather than a tier field on the def, for the same reason the
/// recycler is not a furnace with a flag: the archetype is what the wire
/// carries, what the client draws a silhouette from, and what
/// `bench_near` scans — one ledger, three readers. A higher bench
/// satisfies a lower recipe (`bench_tier`), so placing this retires
/// nothing.
pub const ARCH_WORKBENCH2: u8 = 10;
/// Workbench level 3 — the top rung, the gate a raid kit stands behind.
pub const ARCH_WORKBENCH3: u8 = 11;
/// A fixed insert in a window socket; the gaps remain open to shots.
pub const ARCH_WINDOW_BARS: u8 = 12;
/// A lockable roll-up leaf occupying a wall-frame socket.
pub const ARCH_GARAGE_DOOR: u8 = 13;
/// A fixed, transparent insert that stops projectiles.
pub const ARCH_WINDOW_GLASS: u8 = 14;
/// A window cover that opens without a lock.
pub const ARCH_WINDOW_SHUTTER: u8 = 15;
/// Rust's wooden barricade: a free-standing wall of sharpened logs that
/// blocks a body (wire v97 widened `ARCH_BITS` to five for it).
pub const ARCH_BARRICADE: u8 = 16;
/// A planter box (farming v2, `farm.rs`): six bed spots whose plants live in
/// the farm store, and one box slot that is its water tank. A seed goes in
/// the soil by hand (`Command::Plant`); what grows into what is the
/// `[[crop]]` rows in `content/cooking.toml`.
pub const ARCH_PLANTER: u8 = 17;
/// A player's auto turret (`turret.rs`, `NOW.md` §0aa 1): a container whose
/// rounds a gun on top spends on anybody not on its own authorize list
/// (`turret::TurretRecs`). Only its building privilege opens it
/// (`turret::spares`).
pub const ARCH_TURRET: u8 = 18;
/// A player's vending machine (`shop.rs`, the compound shop): a container
/// whose stock anyone in reach may buy at the offers its owner set, paid in
/// the island's coin. Only its owner and its owner's crew where it stands
/// move items in or out (`turret::spares`, the turret's rule).
pub const ARCH_VENDING: u8 = 19;
/// Rust's barbed wooden barricade: the log wall with wire wound through it,
/// and a body pressed against it is cut (`World::prick_deploys`, Rust's tree
/// items). The barricade's volume.
pub const ARCH_BARRICADE_BARBED: u8 = 20;
/// Rust's wooden floor spikes: a board of stakes a body walks over and is
/// hurt standing on (`World::prick_deploys`). Walk-over, like a fire pit.
pub const ARCH_FLOOR_SPIKES: u8 = 21;
/// A rug: a flat cloth floor piece a body walks over. Its row's comfort
/// (`deployables.toml` `comfort`, `World::furnish_comfort`) is what it does.
pub const ARCH_RUG: u8 = 22;
/// A water catcher (farming v2, `farm.rs`): a tarp funnel over a barrel. It
/// banks rain under open sky, fills an empty waterskin in its one slot, and
/// waters the planters and ground plants within its reach.
pub const ARCH_CATCHER: u8 = 23;
/// Electricity (`power.rs`): Rust's small generator — a box of low grade
/// fuel that burns like a furnace's (`oven.rs`) and puts power out while it
/// runs.
pub const ARCH_GENERATOR: u8 = 24;
/// A solar panel: power by daylight (`power::solar_rw`).
pub const ARCH_SOLAR: u8 = 25;
/// A rechargeable battery, small or large by its row's numbers.
pub const ARCH_BATTERY: u8 = 26;
/// A switch: passes power on while it is on (`DeployRec::open`).
pub const ARCH_SWITCH: u8 = 27;
/// A splitter: one input, three outputs, split evenly.
pub const ARCH_SPLITTER: u8 = 28;
/// A root combiner: two inputs summed into one output.
pub const ARCH_COMBINER: u8 = 29;
/// A ceiling light: lit with its draw met, the rest passed on.
pub const ARCH_LIGHT: u8 = 30;
/// The large storage box: a chest of its own size with the widest store
/// ([`box_slots`]).
pub const ARCH_BOX_LARGE: u8 = 31;
/// Double doors: two leaves for a wall frame. The sim treats them as the
/// garage door; wood or metal is the row's matter.
pub const ARCH_DOUBLE_DOOR: u8 = 32;
/// A wooden ladder ([`LADDER_H_M`]): a body walks through it and climbs it
/// (`movement::step`). Anyone may stand one in anyone's claim, and anyone may
/// take one away.
pub const ARCH_LADDER: u8 = 33;
/// The last archetype: what every table is sized by and the wire bounds on.
pub const ARCH_MAX: u8 = ARCH_LADDER;

/// How tall a ladder stands, metres: over a raised foundation and a storey.
pub const LADDER_H_M: f32 = 5.0;
/// Where a hand takes hold of one to lift it, metres over its foot.
pub const LADDER_HAND_M: f32 = 1.2;

/// The blocked volume of each archetype, `[w, h, d]` full extents in
/// metres, centred on the deploy's cell centre with its base at the
/// piece formula's height (`collide::col_base_y + level·LEVEL_H_M` — the
/// same expression the client's `level_base_y` draws at). **A zero row
/// never blocks**, and four rows are zero on purpose:
///
/// - **bag** — a 0.32 m mat a body walks over, and the respawn anchor; a
///   bag that blocked would let eight of them wall a doorway for cloth.
/// - **fire** — the genre walks over its campfire, and the burn the pit
///   owes a body standing in it is a damage feature, not a wall.
/// - **door** — blocks as an *edge*, through the shut bits the store
///   already keeps in lockstep (`collide::ColMasks::shut_*`).
/// - **lock** — never a `DeployRec` at all.
///
/// The six non-zero rows are the client's own authored `DEPLOY` sizes
/// (`render/structures.rs`), digit for digit — real-world dimensions,
/// `DECISIONS.md` §open "deployable proportions" — and
/// `crates/client/tests/greybox.rs` holds the two tables equal, which is
/// the comparison that item said could not exist while the sim had no
/// table. Sim truth now: a row here is a collision change (wall 5 —
/// `test_replay` moves with it, deliberately).
pub const DEPLOY_VOL: [[f32; 3]; ARCH_MAX as usize + 1] = [
    [0.0, 0.0, 0.0],     // 0 bag — walk-over
    [1.54, 1.8, 0.92],   // 1 hearth — Rust's cupboard, as tall as you
    [1.2, 0.65, 0.7],    // 2 box
    [0.0, 0.0, 0.0],     // 3 fire — walk-over
    [1.56, 1.14, 1.02],  // 4 furnace
    [1.92, 1.08, 0.84],  // 5 workbench
    [0.0, 0.0, 0.0],     // 6 door — the shut bit's business
    [0.0, 0.0, 0.0],     // 7 lock — never a record
    [1.69, 1.495, 1.17], // 8 recycler
    [1.8, 0.96, 0.96],   // 9 research table
    [1.92, 1.2, 0.96],   // 10 workbench 2 — taller and deeper than 5
    [2.07, 1.265, 0.92], // 11 workbench 3 — the widest bench
    [0.0, 0.0, 0.0],     // window bars — edge insert
    [0.0, 0.0, 0.0],     // garage door — edge insert
    [0.0, 0.0, 0.0],     // glass — edge insert
    [0.0, 0.0, 0.0],     // shutters — edge insert, not a solid nibble
    [1.8, 1.4, 0.6],     // 16 barricade — a log wall
    [1.6, 0.5, 0.8],     // 17 planter — a raised bed
    [0.7, 0.6, 0.7],     // 18 turret — the base; the gun stands on it
    [0.9, 1.9, 0.8],     // 19 vending machine
    [1.8, 1.4, 0.6],     // 20 barbed barricade — the barricade's wall
    [0.0, 0.0, 0.0],     // 21 floor spikes — walk-over, and that is the trap
    [0.0, 0.0, 0.0],     // 22 rug — a floor covering, walked on
    [0.9, 1.1, 0.9],     // 23 water catcher — a funnel over a barrel
    [1.0, 0.8, 0.6],     // 24 small generator — an engine on a frame
    [1.6, 1.2, 1.0],     // 25 solar panel — a tilted panel on its stand
    [0.6, 0.5, 0.4],     // 26 battery — both sizes draw at one size
    [0.0, 0.0, 0.0],     // 27 switch — a box on the wall's foot, walk-over
    [0.0, 0.0, 0.0],     // 28 splitter — walk-over
    [0.0, 0.0, 0.0],     // 29 root combiner — walk-over
    [0.0, 0.0, 0.0],     // 30 ceiling light — hangs, walk-over
    [1.9, 0.9, 0.9],     // 31 large box
    [0.0, 0.0, 0.0],     // 32 double doors — edge insert
    [0.0, 0.0, 0.0],     // 33 ladder — climbed, not walked into
];

/// The blocked volume of `arch` as `(half_w, h, half_d)`, or `None` for
/// an archetype that never blocks. The one lookup both `collide.rs`'s
/// queries and the lockstep writers below go through.
#[inline]
pub fn solid_vol(arch: u8) -> Option<(f32, f32, f32)> {
    let [w, h, d] = *DEPLOY_VOL.get(arch as usize)?;
    if h <= 0.0 {
        return None;
    }
    Some((w * 0.5, h, d * 0.5))
}

/// How tall a deployable a body walks over stands to a swing or a shot,
/// metres from its floor, or `None` for one that is not walked over: a
/// solid one is met by its volume ([`solid_vol`]), an insert as its edge.
///
/// It stops the blow and nothing else — no body, no ground. The bag, the
/// fire and the spikes are lower than they draw, so a body lying on one is
/// still met first; the small parts are the client's `DEPLOY` heights.
#[inline]
pub const fn low_h(arch: u8) -> Option<f32> {
    match arch {
        ARCH_BAG | ARCH_FIRE | ARCH_FLOOR_SPIKES => Some(0.15),
        ARCH_RUG => Some(0.02),
        ARCH_SWITCH => Some(0.3),
        ARCH_SPLITTER | ARCH_COMBINER => Some(0.2),
        ARCH_LIGHT => Some(0.15),
        ARCH_LADDER => Some(LADDER_H_M),
        _ => None,
    }
}

/// Whether a deployable on a slope stands straight up on its lowest corner
/// rather than lying along the ground.
#[inline]
pub fn upright(arch: u8) -> bool {
    solid_vol(arch).is_some() || arch == ARCH_LADDER
}

const _: () = {
    // Every row that blocks is free-placed on the rectangle it blocks with:
    // `footprint::DEPLOY_FOOT` is the placement table and this is the
    // collision one, and a box whose rectangle disagreed with its volume
    // would be placed clear of a wall it then stood inside. The volume's
    // reach bounds the collision walks' cell scan (`SOLID_REACH_M`).
    let mut i = 0;
    while i < DEPLOY_VOL.len() {
        let w = DEPLOY_VOL[i][0];
        let d = DEPLOY_VOL[i][2];
        // Walked over and free-placed are one question: a row with a footprint
        // and neither a volume nor a low height could never be broken.
        assert!(
            low_h(i as u8).is_some() == (crate::footprint::DEPLOY_FOOT[i][0] > 0.0 && w <= 0.0)
        );
        if DEPLOY_VOL[i][1] > 0.0 {
            assert!(w == crate::footprint::DEPLOY_FOOT[i][0]);
            assert!(d == crate::footprint::DEPLOY_FOOT[i][1]);
            let (hw, hd) = (w * 0.5, d * 0.5);
            assert!(
                hw * hw + hd * hd
                    <= crate::footprint::SOLID_REACH_M * crate::footprint::SOLID_REACH_M
            );
        }
        i += 1;
    }
};

/// The **access verb's** operations — `Command::Access`'s `op`, wire
/// `ACT_ACCESS`. One action with an op field rather than nine action
/// codes, because the action space was full at 15 in four bits and a
/// width bump there costs every C→S message a bit; the op is four bits
/// inside this one payload instead.
///
/// **One op space, three stores, and that is the point.** 0..=5 run against
/// the code lock at a door (`lock.rs`); 6..=8 run against the hearth's
/// crew (`crew_op`); 9..=13 against an auto turret's list and mode
/// (`turret::auth_op`). They share a space because they are one question —
/// *who may do this here* — and the answer is a `Roster` either way; and
/// they share a *wire field*, so a second space would mean a second width
/// for the domain gate to bound and a second chance to get it wrong.
///
/// The home of the whole space is here rather than in `lock.rs` because
/// the dispatcher is here: a module that declared ops it does not
/// implement would be a comment that goes stale silently.
pub const ACCESS_OP_SET_CODE: u8 = 0;
pub const ACCESS_OP_SET_GUEST: u8 = 1;
pub const ACCESS_OP_ENTER: u8 = 2;
pub const ACCESS_OP_LOCK: u8 = 3;
pub const ACCESS_OP_UNLOCK: u8 = 4;
pub const ACCESS_OP_TAKE: u8 = 5;
/// Join the crew of the hearth at the address (hearth crew v1).
pub const ACCESS_OP_CREW_JOIN: u8 = 6;
/// Leave it.
pub const ACCESS_OP_CREW_LEAVE: u8 = 7;
/// Clear it back to the clearer alone.
pub const ACCESS_OP_CREW_CLEAR: u8 = 8;
/// Put yourself on the auto turret's list at the address (`turret.rs`).
pub const ACCESS_OP_TURRET_AUTH: u8 = 9;
/// Take yourself off it.
pub const ACCESS_OP_TURRET_DEAUTH: u8 = 10;
/// Empty it, owner and all (Rust's `ClearList`).
pub const ACCESS_OP_TURRET_CLEAR: u8 = 11;
/// Peacekeeper: it shoots only the hostile (Rust's `SERVER_Peacekeeper`).
pub const ACCESS_OP_TURRET_PEACEKEEPER: u8 = 12;
/// Attack all: it shoots anybody off its list (Rust's `SERVER_AttackAll`).
pub const ACCESS_OP_TURRET_ATTACK_ALL: u8 = 13;
/// The highest op above, named rather than counted — the wire refuses
/// past it and the sim refuses past it, in that order.
pub const ACCESS_OP_MAX: u8 = ACCESS_OP_TURRET_ATTACK_ALL;
/// Whether an op addresses the hearth's crew rather than a door's lock.
/// The one place the split is written down, so the wire's range check and
/// the dispatcher cannot disagree about which half an op belongs to.
pub fn op_is_crew(op: u8) -> bool {
    matches!(
        op,
        ACCESS_OP_CREW_JOIN | ACCESS_OP_CREW_LEAVE | ACCESS_OP_CREW_CLEAR
    )
}
/// Whether an op addresses an auto turret's list (`turret::auth_op`).
pub fn op_is_turret(op: u8) -> bool {
    (ACCESS_OP_TURRET_AUTH..=ACCESS_OP_TURRET_ATTACK_ALL).contains(&op)
}

/// A storage box, small or large.
pub const fn is_chest(arch: u8) -> bool {
    matches!(arch, ARCH_BOX | ARCH_BOX_LARGE)
}

/// How many slots a container of `arch` has. Records are all stored
/// `BOX_SLOTS` wide; the move verb, the client's grid and the agents stop
/// here, so nothing is ever put where nobody can see it.
pub const fn box_slots(arch: u8) -> usize {
    match arch {
        ARCH_BOX_LARGE => BOX_SLOTS,
        ARCH_BOX => BOX_SMALL_SLOTS,
        _ => STATION_SLOTS,
    }
}

/// Does a deployable of this archetype hold items — that is, does
/// placing it stand up a container record in the box store?
///
/// Five archetypes say yes and they share one store deliberately: a
/// storage box is a container, an oven (`oven.rs`) is a container that
/// burns, a recycler is a container that converts, and a research table
/// (research table v1) is a container that makes paper. One store means
/// one address space, one `CONT_BOX` handle, one reach rule and one spill
/// path when a raid takes the thing apart — so a campfire's contents, and
/// a research half done, fall on the floor by the same route a box's do,
/// with no second contract on the wire and none in the sim.
pub fn holds_items(arch: u8) -> bool {
    is_chest(arch)
        || arch == ARCH_FIRE
        || arch == ARCH_FURNACE
        || arch == ARCH_RECYCLER
        || arch == ARCH_RESEARCH
        || arch == ARCH_PLANTER
        || arch == ARCH_CATCHER
        || arch == ARCH_TURRET
        || arch == ARCH_VENDING
        || arch == ARCH_GENERATOR
}

/// A workbench archetype's rung on the bench ladder, `0` for anything
/// that is not a bench. The one place the arch→tier mapping is written,
/// so the craft gate (`craft::enqueue`), the tree gate
/// (`research::unlock`) and the scan above cannot disagree about what a
/// bench is worth. The tier deliberately equals the `STATION_WORKBENCH*`
/// code it satisfies (`craft.rs` asserts the two ladders line up).
#[inline]
pub const fn bench_tier(arch: u8) -> u8 {
    match arch {
        ARCH_WORKBENCH => 1,
        ARCH_WORKBENCH2 => 2,
        ARCH_WORKBENCH3 => 3,
        _ => 0,
    }
}

/// What a code lock may bolt onto: a door's leaf, a storage box's lid
/// (lock v1; locks on boxes, `reference/DOORS.md` §9.8), and a hearth
/// (hearth lock v0, `reference/BUILDING.md` §2). The fire and the furnace
/// are containers too and deliberately **not** here — the reference locks
/// neither, and an oven is a shared amenity whose cook loop rewrites its
/// own slots, so a lock on one would be a claim the sim itself ignores
/// every burn tick.
///
/// **A hearth's lock is its crew's invitation, not its door.** The
/// reference's cupboard is anyone's to authorize on until a code lock is
/// bolted to it; ours refuses strangers bare, because our reach is planar
/// and sees through walls (`crew_op`'s doc), so the lock cannot be what
/// keeps them out. What it adds is the half the bare rule left missing: a
/// hand the lock remembers at full rights may join the crew
/// ([`hearth_admits`]), so a code told to a friend is how a base is shared.
pub fn lockable(arch: u8) -> bool {
    matches!(
        arch,
        ARCH_DOOR | ARCH_GARAGE_DOOR | ARCH_DOUBLE_DOOR | ARCH_HEARTH
    ) || is_chest(arch)
}

/// The one archetype the use verb toggles. Named so `use_door` and
/// `lock_op` can share `door_in_reach` while disagreeing about what may
/// stand at the address: a box carries a lock, but pressing E at one is
/// the container panel's business, never a leaf toggle.
pub fn arch_is_door(arch: u8) -> bool {
    matches!(
        arch,
        ARCH_DOOR | ARCH_GARAGE_DOOR | ARCH_DOUBLE_DOOR | ARCH_WINDOW_SHUTTER
    )
}

/// Placement-class codes (schema order).
pub const PLACE_GROUND: u8 = 0;
pub const PLACE_FOUNDATION: u8 = 1;
pub const PLACE_DOORWAY: u8 = 2;
pub const PLACE_ANY: u8 = 3;
/// On a door — the only class that wants the address **occupied**, and
/// occupied by one specific archetype at that.
pub const PLACE_DOOR: u8 = 4;
pub const PLACE_WINDOW: u8 = 5;
pub const PLACE_FRAME: u8 = 6;

/// The structural socket required by an edge insert.
pub fn socket_shape(placement: u8) -> Option<u8> {
    match placement {
        PLACE_DOORWAY => Some(SHAPE_DOORWAY),
        PLACE_WINDOW => Some(SHAPE_WINDOW),
        PLACE_FRAME => Some(SHAPE_FRAME),
        _ => None,
    }
}

/// Inserts share the existing shut bits: the supporting shape determines
/// the geometry. A window's bit means bars present; a door's means closed.
pub fn edge_insert(arch: u8) -> bool {
    arch_is_door(arch) || matches!(arch, ARCH_WINDOW_BARS | ARCH_WINDOW_GLASS)
}

/// Authored bar stock width, metres (DECISIONS.md, inserts v0).
pub const WINDOW_BAR_M: f32 = 0.06;
/// Three vertical bars and two rails; bounded at compile time.
pub const WINDOW_BAR_COUNT: usize = 3;

/// One rectangular insert part in its edge's local frame: along-edge bounds
/// and height above the column floor. Shared by shots and the renderer.
#[derive(Clone, Copy, Debug, Default)]
pub struct InsertPart {
    pub lo: f32,
    pub hi: f32,
    pub bottom: f32,
    pub top: f32,
}

/// Closed geometry. Open garage doors roll into their frame's solid header.
pub fn insert_parts(arch: u8) -> ([InsertPart; WINDOW_BAR_COUNT + 2], usize) {
    use crate::collide::{DOOR_HEAD_M, DOOR_POST_W_M, FRAME_RIM_M, WINDOW_HEAD_M, WINDOW_SILL_M};
    let mut parts = [InsertPart::default(); WINDOW_BAR_COUNT + 2];
    let span = crate::build::BUILD_CELL_M;
    match arch {
        ARCH_DOOR | ARCH_GARAGE_DOOR | ARCH_DOUBLE_DOOR => {
            let (rim, top) = if arch == ARCH_DOOR {
                (DOOR_POST_W_M, DOOR_HEAD_M)
            } else {
                (FRAME_RIM_M, LEVEL_H_M - FRAME_RIM_M)
            };
            parts[0] = InsertPart {
                lo: rim,
                hi: span - rim,
                bottom: 0.0,
                top,
            };
            (parts, 1)
        }
        ARCH_WINDOW_GLASS | ARCH_WINDOW_SHUTTER => {
            parts[0] = InsertPart {
                lo: DOOR_POST_W_M,
                hi: span - DOOR_POST_W_M,
                bottom: WINDOW_SILL_M,
                top: WINDOW_HEAD_M,
            };
            (parts, 1)
        }
        ARCH_WINDOW_BARS => {
            let width = span - 2.0 * DOOR_POST_W_M;
            for (i, part) in parts[..WINDOW_BAR_COUNT].iter_mut().enumerate() {
                let mid = DOOR_POST_W_M + width * (i + 1) as f32 / (WINDOW_BAR_COUNT + 1) as f32;
                *part = InsertPart {
                    lo: mid - WINDOW_BAR_M * 0.5,
                    hi: mid + WINDOW_BAR_M * 0.5,
                    bottom: WINDOW_SILL_M,
                    top: WINDOW_HEAD_M,
                };
            }
            parts[WINDOW_BAR_COUNT] = InsertPart {
                lo: DOOR_POST_W_M,
                hi: span - DOOR_POST_W_M,
                bottom: WINDOW_SILL_M,
                top: WINDOW_SILL_M + WINDOW_BAR_M,
            };
            parts[WINDOW_BAR_COUNT + 1] = InsertPart {
                lo: DOOR_POST_W_M,
                hi: span - DOOR_POST_W_M,
                bottom: WINDOW_HEAD_M - WINDOW_BAR_M,
                top: WINDOW_HEAD_M,
            };
            (parts, WINDOW_BAR_COUNT + 2)
        }
        _ => (parts, 0),
    }
}

/// Thickness across the edge, shared with the rendered insert.
pub fn insert_thickness(arch: u8) -> f32 {
    if arch == ARCH_WINDOW_BARS {
        WINDOW_BAR_M
    } else {
        crate::collide::WALL_THICKNESS_M * 0.5
    }
}

pub fn insert_solid_at(arch: u8, along: f32, height: f32, radius: f32) -> bool {
    let (parts, n) = insert_parts(arch);
    parts[..n].iter().any(|p| {
        along + radius >= p.lo
            && along - radius <= p.hi
            && height + radius >= p.bottom
            && height - radius <= p.top
    })
}

/// Integer refusal reasons (CLAUDE.md wall 3), carried by
/// EV_DEPLOY_REFUSED / the deploy-refused wire subtype.
pub const REFUSE_D_KIND: u32 = 0;
pub const REFUSE_D_SPOT: u32 = 1;
pub const REFUSE_D_SUPPORT: u32 = 2;
pub const REFUSE_D_TERRAIN: u32 = 3;
pub const REFUSE_D_REACH: u32 = 4;
pub const REFUSE_D_COST: u32 = 5;
pub const REFUSE_D_FULL: u32 = 6;
pub const REFUSE_D_CLAIM: u32 = 7;
pub const REFUSE_D_OVERLAP: u32 = 8;
pub const REFUSE_D_BAG_CAP: u32 = 9;
pub const REFUSE_D_HEARTH: u32 = 10;
/// A use request named an address holding no door — or a lock op named
/// one holding nothing a lock bolts to (`lockable`).
pub const REFUSE_D_DOOR: u32 = 11;
/// The lock says no: a use on a locked door you are not remembered by, a
/// move against a locked box's slots (locks on boxes, `world.rs`), or a
/// full-rights lock op from a guest or a stranger (lock v1). One reason
/// for every half, because all of them are the same sentence — *this lock
/// does not know you* — and a client that could tell them apart would
/// learn something about the lock it was refused by. Also a stranger's
/// lift of a bag still cooling down, for the same reason
/// ([`REFUSE_D_BAG_SPENT`] is its owner's).
pub const REFUSE_D_OWNER: u32 = 12;
/// A use press on an oven with nothing in it that burns (oven v0,
/// `oven.rs`). Lighting is a match, not a delivery: the fuel has to be
/// inside already.
pub const REFUSE_D_FUEL: u32 = 13;
/// A lock op named an address carrying no lock (lock v1).
pub const REFUSE_D_NO_LOCK: u32 = 14;
/// A lock placement named a door that already carries one. The reference's
/// rule and ours: one lock per door, and bolting a second on is how a
/// raider would otherwise evict an owner for the price of an item.
pub const REFUSE_D_HAS_LOCK: u32 = 15;
/// Wrong code. The shock has already been taken off the sender's hp —
/// this is the announcement, not the punishment.
pub const REFUSE_D_CODE: u32 = 16;
/// The keypad is shut: `lock::LOCKOUT_TRIES` wrong codes inside
/// `lock::LOCKOUT_TICKS`. A *correct* code is refused too while it lasts,
/// which is the point.
pub const REFUSE_D_LOCKOUT: u32 = 17;
/// A remembered list is full (`limits.rs` `LOCK_AUTH_CAP` /
/// `LOCK_GUEST_CAP`). Wall 4's overflow policy, said out loud: refuse,
/// never evict — a door that forgot its owner is the one failure this cap
/// may not have.
pub const REFUSE_D_AUTH_FULL: u32 = 18;
/// A pickup named a container that still has something in it. Refused
/// rather than spilled: a box that vanished with its contents into an
/// inventory that could not hold them would be the worst kind of loss —
/// silent, and caused by the player's own verb.
pub const REFUSE_D_NOT_EMPTY: u32 = 19;
/// Farming v2 (`farm.rs`): the stack named is not a seed this island grows,
/// or the hand holds no full waterskin for a water.
pub const REFUSE_D_PLANT_ITEM: u32 = 20;
/// The bed spot is past the planter's six, or already holds a plant.
pub const REFUSE_D_PLANT_SPOT: u32 = 21;
/// Nothing grows here: open ground the seed cannot take — the sea's edge,
/// a road, an authored site, a slope, a biome that is not soft, a roof or
/// something built over it (`farm::ground_ok`).
pub const REFUSE_D_PLANT_SOIL: u32 = 22;
/// The island's plant store is full (`limits::MAX_PLANTS`).
pub const REFUSE_D_PLANTS_FULL: u32 = 23;
/// The plant is not at the stage the verb needs (a pick before it is ripe).
pub const REFUSE_D_PLANT_STAGE: u32 = 24;
/// The planter's tank has no room for a skin.
pub const REFUSE_D_PLANT_WATER: u32 = 25;
/// Not from the water (water pass): a swimmer puts nothing down
/// (`movement::swimming`), `build::REFUSE_B_SWIMMING`'s rule.
pub const REFUSE_D_SWIMMING: u32 = 26;
/// One hand's share of a shard-wide store is placed already: its
/// hearths (`limits::MAX_HEARTHS_PER_OWNER`), its
/// containers (`limits::MAX_BOXES_PER_OWNER`), its turrets
/// (`limits::MAX_TURRETS_PER_OWNER`) or its power parts
/// (`limits::MAX_POWER_NODES_PER_OWNER`). Its own reason rather than
/// `REFUSE_D_FULL`: the world is not full, this hand's share is, and the
/// fix is to take one of yours up.
pub const REFUSE_D_OWN_CAP: u32 = 27;
/// A pickup named a sleeping bag still cooling down from a respawn
/// (`Deploys::bag_ready`): lifted and set back down it would be born ready.
/// Told to the bag's owner only; any other hand hears `REFUSE_D_OWNER`, so
/// the refusal does not tell a stranger somebody just woke there.
pub const REFUSE_D_BAG_SPENT: u32 = 28;
/// A wire longer than the content's span (`power.rs`, `[power]` `wire_max_m`).
pub const REFUSE_D_WIRE_FAR: u32 = 29;
/// A wire to a port the part does not have, or one already wired.
pub const REFUSE_D_WIRE_PORT: u32 = 30;
/// A wire that would feed a part its own power back (`power::would_loop`).
pub const REFUSE_D_WIRE_LOOP: u32 = 31;
/// The highest deploy refusal; both ends of the wire refuse anything past it.
pub const REFUSE_D_MAX: u32 = REFUSE_D_WIRE_LOOP;
// Hearth crew v1 adds **no reason codes**, and that is deliberate. A crew
// op at an address holding no hearth is `REFUSE_D_HEARTH`, which the feed
// verb already says in those words; a crew op from a hand the hearth does
// not know is `REFUSE_D_OWNER`, for the reason the lock's is — *this
// thing does not know you* is one sentence whichever list refused it. The
// reason ledger is a closed set the client's table mirrors row for row
// (`client/ui/refusals.rs`), and two codes for one sentence is exactly
// how the two drift.

/// The **legacy** hearth privilege radius in meters, planar from the
/// hearth's cell center. Proposed default, DECISIONS.md §open
/// ("deployables v0"). No live path asks it any more: the build verbs
/// moved to the base's own volume with privilege v1 (`claim.rs`), and
/// the upkeep sweep followed onto the cached form of the same shape —
/// the split old `NOW.md` §0aa item 1 named (`git show 9a069f4:NOW.md`) is closed. What still reads it
/// is [`Deploys::foreign_claim`], the circle kept as the crew tests'
/// probe.
pub const HEARTH_RADIUS_M: f32 = 24.0;
/// A hand's reach to a station in the box store — a box, a furnace, a
/// bench, a research table — planar from the feet to its middle. The
/// reference's ~3 m use reach is to the thing's surface, and a big
/// station's middle is a metre past that; a door, a bag or a loose stack
/// is reached to itself, at `backpack::LOOT_REACH_M`. It was the 5 m build
/// arm until 2026-10-20.
pub const STATION_REACH_M: f32 = 4.0;
/// Upkeep/decay cadence: one period per real hour at the 30 Hz tick.
/// Proposed default, DECISIONS.md §open ("upkeep/decay v0").
pub const UPKEEP_PERIOD_TICKS: u64 = 108_000;
/// How often the shard re-tells a hearth's crew standing in its claim what
/// it holds and what a day costs (the crew HUD vital, NOW §0up 3): every
/// ten seconds. Not sim state — the server's cadence, kept here so the
/// client's staleness rule (`ui::hearth::vital`) reads the same number.
pub const CREW_VITAL_TICKS: u64 = 10 * crate::limits::TICK_HZ as u64;
/// Periods per day — the divisor that spreads `upkeep_pct_per_day`
/// (content/balance.toml) over hourly charges. Calendar arithmetic, not
/// a knob.
pub const PERIODS_PER_DAY: u32 = 24;
/// Materials the decay ladder is keyed by — `build::MAT_*`, whose set is
/// closed and four long (twig, wood, stone, metal).
pub const DECAY_MATERIALS: usize = 4;

/// Fallback decay per period, % of max hp, for content that prices no
/// ladder and for the one store that has no material: **deployables**.
/// A box is not wood or stone in the piece sense, so it keeps the flat
/// rate the whole world used before upkeep/decay v1.
/// Proposed default, DECISIONS.md §open ("upkeep/decay v0").
pub const DECAY_PCT_PER_PERIOD: u32 = 5;
/// Units per upkeep material one feed press moves. Proposed default,
/// DECISIONS.md §open ("deployables v0"); 100 → 500 with the ceiling below,
/// so filling a row is twenty presses rather than a hundred.
pub const FEED_CHUNK: u32 = 500;
/// Stock ceiling per material per hearth. Proposed default, DECISIONS.md
/// §open ("deployables v0"); 2 000 → 10 000 under upkeep v2's rent ladder,
/// where 2 000 of stone kept a 100-piece stone base for about ten hours and
/// a 190-piece one for three and a half — short of the 24 h grief cover a
/// full hearth is meant to buy, and short of a night's sleep.
pub const STOCK_MAX: u32 = 10_000;
/// Bags one player may have placed (ALPHA.md §1 knob, DECISIONS.md §open
/// "bag cooldown · cap": 8).
pub const BAG_CAP: usize = 8;
/// Ticks a bag sleeps for after a body wakes on it — the other half of the
/// same spoken knob (ALPHA.md §1, DECISIONS.md §open "bag cooldown · cap":
/// **5 min**), in the only unit the sim owns. 5 × 60 × `TICK_HZ` = 9 000 at
/// the 30 Hz tick, written as the literal it evaluates to because the knob
/// registry gate pins declarations, not expressions;
/// `the_cooldown_is_five_minutes_of_ticks` is what holds the arithmetic.
pub const BAG_COOLDOWN_TICKS: u64 = 9_000;
/// Hour-steps one sweep visit processes at most (bounded catch-up; the
/// sweep revisits every entry far inside one period, so >1 only happens
/// after a tick-jump). Bounded-work constant, not a knob.
const SWEEP_CATCHUP_MAX: u32 = 4;

/// What a deployable is made of (`content/deployables.toml` `matter`).
/// The sim never reads it: it rides `SUB_DEPLOY_DEFS` so a client can say
/// what a blow on the thing sounds and looks like. Its own ledger rather
/// than `build::MAT_*`, because no deployable is twig and a bag is cloth.
pub const MATTER_WOOD: u8 = 0;
pub const MATTER_STONE: u8 = 1;
pub const MATTER_METAL: u8 = 2;
pub const MATTER_CLOTH: u8 = 3;
/// The highest live `MATTER_*`.
pub const MATTER_MAX: u8 = MATTER_CLOTH;

/// One baked deployable row. `hp == 0` ⇒ inert (the empty-table row).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeployDef {
    pub arch: u8,
    pub placement: u8,
    pub hp: u16,
    /// A `MATTER_*` code. Presentation only (see [`MATTER_WOOD`]).
    pub matter: u8,
    /// Item index placing consumes one unit of (the deployable's item).
    pub item: u16,
    /// Live rows of `costs`. Zero ⇒ the bake found no recipe for `item`,
    /// so this row has no quoted price and `repair` refuses rather than
    /// mending it free.
    pub n_costs: u8,
    /// What the deployable's own recipe consumes, `(item index, units)` —
    /// the raw materials, not the one crafted item placement takes.
    ///
    /// Placement charges one `item`; repair cannot, because a fractional
    /// share of one item rounds to the whole thing and a scratched door
    /// would cost a whole door. So a repair is priced against what the
    /// door was *made* of, pro-rata, exactly as a piece is priced against
    /// `PieceDef::costs` — one formula, two stores.
    pub costs: [(u16, u16); MAX_DEPLOY_COSTS],
}

impl DeployDef {
    pub const INERT: Self = Self {
        arch: ARCH_BAG,
        placement: PLACE_GROUND,
        hp: 0,
        matter: MATTER_WOOD,
        item: 0,
        n_costs: 0,
        costs: [(0, 0); MAX_DEPLOY_COSTS],
    };
}

/// The whole deployable ruleset the sim knows, plus the upkeep globals
/// that price decay (baked from `content/balance.toml` §globals and the
/// build table's cost items). Construction input like the gather table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeployContent {
    pub defs: [DeployDef; MAX_DEPLOY_DEFS],
    pub def_count: u16,
    /// Distinct upkeep materials (item indices, ascending) — the union of
    /// the build table's cost items. Hearth stock rows align to these.
    pub mats: [u16; HEARTH_STOCK_ROWS],
    pub mat_count: u8,
    /// `content/balance.toml` globals.upkeep_pct_per_day.
    pub upkeep_pct_per_day: u16,
    /// Unpaid decay per period as a % of max hp, indexed by
    /// `build::MAT_*` (upkeep/decay v1). A zero entry means the content
    /// priced no ladder and `DECAY_PCT_PER_PERIOD` answers instead, which
    /// is what keeps an older `balance.toml` playing the game it played.
    pub decay_pct: [u16; DECAY_MATERIALS],
    /// The rent's size ladder (upkeep v2, [`crate::upkeep::tax`]):
    /// `(after, permille)` — past `after` graded pieces in one base, each
    /// further piece's day costs `permille` ‰ of its build cost rather than
    /// the rung below. The first rung is `upkeep_pct_per_day`, so an empty
    /// ladder is upkeep/decay v1's flat rate exactly.
    pub upkeep_steps: [(u16, u16); UPKEEP_STEPS],
    pub upkeep_step_count: u8,
    /// Percent of its ladder rate an unpaid piece rots at while something
    /// is built over it (upkeep v2, [`crate::upkeep::inside`]). Zero means
    /// the content priced none and the full rate answers — v1's game.
    pub inside_decay_pct: u16,
    /// Upkeep periods a destroyed hearth's stock may still buy its base
    /// ([`grieve`], upkeep v2). Zero is the content pricing none, and no
    /// death buys anything — v1's game.
    pub grief_periods: u16,
    /// The key lock's item ([`NO_KEY_LOCK`] when content ships none). A
    /// lock placed from this item is keyed (`lock::LockRec::fresh_key`);
    /// any other lock item is a code lock.
    pub key_lock_item: u16,
    /// The coin a vending machine's offers are priced in (`shop.rs`), the
    /// island's junk; [`NO_SHOP_COIN`] when content ships none, and then
    /// every purchase refuses.
    pub shop_coin: u16,
}

/// `DeployContent::key_lock_item` when no key lock exists.
pub const NO_KEY_LOCK: u16 = u16::MAX;
/// `DeployContent::shop_coin` when content names no coin.
pub const NO_SHOP_COIN: u16 = u16::MAX;

impl DeployContent {
    /// Inert: no deployable exists, every request refuses, nothing
    /// decays (no materials priced). `World::new` starts here.
    pub const EMPTY: Self = Self {
        defs: [DeployDef::INERT; MAX_DEPLOY_DEFS],
        def_count: 0,
        mats: [0; HEARTH_STOCK_ROWS],
        mat_count: 0,
        upkeep_pct_per_day: 0,
        decay_pct: [0; DECAY_MATERIALS],
        upkeep_steps: [(0, 0); UPKEEP_STEPS],
        upkeep_step_count: 0,
        inside_decay_pct: 0,
        grief_periods: 0,
        key_lock_item: NO_KEY_LOCK,
        shop_coin: NO_SHOP_COIN,
    };

    /// Synthetic table for the parity/replay/alloc gates, over the gather
    /// probe fixture's items (fixture, not game content). Rows cover the
    /// hearth, a station, a door, and a ground deploy so every placement
    /// class and the claim/upkeep paths ride the gates.
    ///
    /// Repair prices are items 0 and 1 — the build fixture's cost items,
    /// so an inventory stocked for building can already pay for mending.
    /// The door carries two rows on purpose: a multi-material deployable
    /// repair is the case where a half-paid payment would show. The bag
    /// carries none, also on purpose, so `REFUSE_B_UNPRICED` has a live
    /// target inside the gates rather than only in a unit test.
    pub fn probe_fixture() -> Self {
        let mut d = Self::EMPTY;
        d.def_count = 8;
        d.defs[0] = DeployDef {
            arch: ARCH_HEARTH,
            placement: PLACE_FOUNDATION,
            hp: 100,
            matter: MATTER_WOOD,
            item: 2,
            n_costs: 2,
            costs: [(0, 30), (1, 10), (0, 0), (0, 0)],
        };
        d.defs[1] = DeployDef {
            arch: ARCH_WORKBENCH,
            placement: PLACE_ANY,
            hp: 80,
            matter: MATTER_WOOD,
            item: 3,
            n_costs: 1,
            costs: [(0, 20), (0, 0), (0, 0), (0, 0)],
        };
        d.defs[2] = DeployDef {
            arch: ARCH_DOOR,
            placement: PLACE_DOORWAY,
            hp: 60,
            matter: MATTER_WOOD,
            item: 4,
            n_costs: 2,
            costs: [(0, 40), (1, 8), (0, 0), (0, 0)],
        };
        d.defs[3] = DeployDef {
            arch: ARCH_BAG,
            placement: PLACE_GROUND,
            hp: 50,
            matter: MATTER_CLOTH,
            item: 5,
            n_costs: 0,
            costs: [(0, 0); MAX_DEPLOY_COSTS],
        };
        // The oven (oven v0): a body deployable on the ground, so the
        // gates can place one, feed it the fixture's fuel (item 0) and
        // watch it burn. `CookContent::probe_fixture` is the other half —
        // item 0 burns to item 5, item 1 cooks into item 6 — and the two
        // fixtures are only meaningful together.
        d.defs[4] = DeployDef {
            arch: ARCH_FIRE,
            placement: PLACE_GROUND,
            hp: 40,
            matter: MATTER_STONE,
            item: 6,
            n_costs: 1,
            costs: [(0, 25), (0, 0), (0, 0), (0, 0)],
        };
        // The code lock (lock v1). In the probe fixture rather than only
        // in `content/` because the parity, alloc and replay gates all
        // install *this* table, and a wall that cannot see a verb is not
        // a wall — the lock ops have to run inside every one of them.
        //
        // Item **7**, not 6: the oven above already spends 6, and two
        // deployables sharing an item would make `lock_row`'s give-back
        // hand out an oven.
        d.defs[5] = DeployDef {
            arch: ARCH_LOCK,
            placement: PLACE_DOOR,
            hp: 40,
            matter: MATTER_METAL,
            item: 7,
            n_costs: 1,
            costs: [(1, 12), (0, 0), (0, 0), (0, 0)],
        };
        // The recycler (recycler v0), here for the lock's reason exactly:
        // the parity, alloc and replay gates install *this* table, and a
        // wall that cannot see a verb is not a wall. `CookContent::
        // probe_fixture` is the other half — item 2 recycles into items 6
        // and 7 on ONE timer, which is the multi-row conversion path and
        // the newest arithmetic in `oven.rs`.
        //
        // Item **8**, the ninth: 0–7 are all spoken for above and by the
        // build fixture's cost items, so `gather::GatherContent::
        // probe_fixture` widened to nine to make room.
        d.defs[6] = DeployDef {
            arch: ARCH_RECYCLER,
            placement: PLACE_GROUND,
            hp: 45,
            matter: MATTER_METAL,
            item: 8,
            n_costs: 1,
            costs: [(1, 15), (0, 0), (0, 0), (0, 0)],
        };
        // The research table (research v0), here for the recycler's and
        // the lock's reason: the parity, alloc and replay gates install
        // *this* table, and a verb no wall can see is not walled.
        // `ResearchContent::probe_fixture` is the other half — item 4
        // unlocks craft recipe 2, which is the blueprint-gated one.
        //
        // Item **10**: 8 is the recycler's and 9 is the box a unit-test
        // fixture appends past the shared set (`boxed_fixture`).
        d.defs[7] = DeployDef {
            arch: ARCH_RESEARCH,
            placement: PLACE_GROUND,
            hp: 45,
            matter: MATTER_METAL,
            item: 10,
            n_costs: 1,
            costs: [(0, 18), (0, 0), (0, 0), (0, 0)],
        };
        // The build probe fixture costs items 0 and 1.
        d.mats = [0, 1, 0, 0];
        d.mat_count = 2;
        d.upkeep_pct_per_day = 10;
        // A ladder in the probe fixture, so the parity/replay/alloc gates
        // walk the *keyed* path rather than the fallback — a wall that
        // only ever sees the default is not watching the feature. Twig
        // leads at 100: one period and a scaffold is gone.
        d.decay_pct = [100, 34, 20, 13];
        // And upkeep v2's rules keyed, for the same reason: a rent ladder
        // with steps low enough that the gates' bases climb it, an inside
        // rate, and a grief window. Keyed is not the same as exercised: the
        // inside discount is on the replay surface because `tests/replay.rs`
        // roofs a twig foundation and asserts it outlives a bare one (NOW
        // §0up 6); parity does not reach it. The grief receipt was not
        // counted; its gates are the unit tests here.
        d.upkeep_steps[0] = (3, 150);
        d.upkeep_steps[1] = (6, 200);
        d.upkeep_step_count = 2;
        d.inside_decay_pct = 10;
        d.grief_periods = 24;
        d
    }
}

/// One placed deployable. Grid-addressed like a piece; `owner` gates
/// hearth privilege (and the later respawn-on-bag lane), never the wire.
///
/// **The address is its name, the pose is where it is** (free placement).
/// A body deployable stands wherever it was placed inside its cell — `pose`
/// is the offset from the cell centre and the facing — and its `loc` is a
/// slot ([`BODY_LOCS`]) so one cell can hold several. An edge insert (a
/// door, a window) keeps an edge `loc` and the centre pose: it lives in its
/// doorway, not anywhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeployRec {
    pub cx: u16,
    pub cz: u16,
    pub level: u8,
    pub loc: u8,
    /// Where in its cell it stands and which way it faces. Sim state,
    /// hashed, saved and on the wire — the client draws it here and walks
    /// into it here.
    pub pose: Pose,
    /// Baked deployable row this address holds.
    pub row: u8,
    pub owner: u32,
    /// Current hp (decay drains it; damage lands in M2).
    pub hp: u16,
    /// Last upkeep period processed (`tick / UPKEEP_PERIOD_TICKS`).
    pub uh: u16,
    /// Door state (ARCH_DOOR only; false for everything else). Doors
    /// place closed; the use action toggles. Sim state, hashed, and on
    /// the wire (the deploy record's open bit, wire v6).
    pub open: bool,
    /// Whether a code lock is bolted to this address (ARCH_DOOR only;
    /// false for everything else). A **mirror** of `lock.rs`'s store, not
    /// the truth — the truth is a `LockRec`, and this bit exists so the
    /// wire and the client can draw the door without ever seeing a code
    /// or a remembered list. Sim state, hashed, on the wire (wire v19).
    pub has_lock: bool,
    /// Whether that lock is locked. The other mirror bit, and the one
    /// that decides whether `lock::LockRec::passes` is consulted at all.
    /// `has_lock == false` implies this is false; the pair is kept in
    /// lockstep by every lock verb and re-derived by
    /// `World::rebuild_doors` after a load, exactly as the collision
    /// index's shut bits are.
    pub locked: bool,
    /// The damage band this record was **sent** at
    /// (`build::damage_band`, 0 = untouched). Wire v44.
    ///
    /// ⚠ Wire-only and filled at encode, exactly as `build::PieceRec::dmg`
    /// is — that field carries the full reasoning, including why the store
    /// deliberately does not maintain this and why it is absent from
    /// `state_hash`. Read it on a client, never on a shard.
    pub dmg: u8,
    /// The lock bolted on is a key lock, not a code lock (wire v120), so
    /// the client draws a padlock and offers no keypad. Wire-only and
    /// filled at encode from the lock store, `dmg`'s posture: not hashed,
    /// not saved. False with no lock.
    pub keyed: bool,
    /// The skin catalog id of the item it was placed from (0 = none), and
    /// the one the item comes back wearing when it is picked up. Sim
    /// state, hashed, saved and on the wire (wire v143).
    pub skin: u16,
}

/// One of your own bags, as the death screen needs to know it: where it
/// stands and whether its cooldown has lapsed.
///
/// **Not a `DeployRec` subset for a reason.** A deploy record is a world
/// fact and rides a broadcast; this is an **own-fact** — `owner` is
/// deliberately not on the wire (`DeployRec`'s own doc), so a client cannot
/// derive which beds are its own from the mirror it already holds, and the
/// alternative to this type is putting an owner id on every deployable
/// anyone can see. `ready` is likewise never broadcast: which of a
/// defender's bags is spent is exactly what a raider would like to know.
///
/// No `owner` field: the message carries only the recipient's own bags, so
/// an owner column would be one value repeated and one more thing that
/// could disagree with the audience it was sent to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BagAnchor {
    pub cx: u16,
    pub cz: u16,
    pub level: u8,
    /// Whether `claim_bag` would take this one **at the tick it was read**.
    /// A cooldown lapses on a clock nothing announces, so this is a
    /// snapshot and not a subscription — see `own_bags`.
    pub ready: bool,
    /// Whole seconds until it is ready, rounded up, at the tick it was
    /// read: 0 exactly when `ready`. The death screen counts it down
    /// itself (Rust's timer on a bag that is still cooling).
    pub wait_s: u16,
}

/// The hearth's crew list — who may build inside its claim. Named so
/// `worldsave` and `state_hash` can spell it without restating the cap.
pub type CrewList = Roster<HEARTH_CREW_CAP>;

/// One hearth's claim + stock + **crew**, in the dense hearth list.
/// Identity is the grid address of its deploy record; stock rows align to
/// `DeployContent::mats`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HearthRec {
    pub cx: u16,
    pub cz: u16,
    pub level: u8,
    /// The body slot its deploy record holds — with the triple, the
    /// address its reach is measured to (`Deploys::hearth_xz`). A hearth
    /// is still alone in its cell and storey (`place_deploy`), so the
    /// triple alone still names it.
    pub loc: u8,
    /// Who placed it. Kept for the reason `LockRec::owner` is kept —
    /// somebody has to be the one it came from — and, like that one, it
    /// is **not** the access check. `crew` is.
    pub owner: u32,
    pub stock: [u32; HEARTH_STOCK_ROWS],
    /// Who may build, upgrade, repair and deploy inside the claim
    /// (hearth crew v1, `reference/BUILDING.md` §9.1). Placing the hearth
    /// joins its crew, which is the reference's own rule — the act of
    /// putting the cupboard down is the act of joining its list (§1 fact
    /// 4) — so this is never empty on a live record.
    pub crew: CrewList,
}

/// A stocked hearth that left the world this tick, parked for [`grieve`]
/// — where it stood and what it held, which is all the drain needs: the
/// building is re-walked from the cell, because the cache that knew its
/// shape is rebuilt before the drain runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GriefRec {
    pub cx: u16,
    pub cz: u16,
    pub stock: [u32; HEARTH_STOCK_ROWS],
}

/// One deployed box's contents, in the dense box list. Identity is the
/// grid address of its deploy record — `(cx, cz, level)`, the same triple
/// a hearth uses — because a box is furniture and has no id to hand out.
/// `loc` is deliberately absent: two boxes never share a cell and a level
/// (placement's occupancy check forbids it), so the triple is already
/// unique, and leaving `loc` out is what lets the client name a box from
/// the deploy record it already drew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoxRec {
    pub cx: u16,
    pub cz: u16,
    pub level: u8,
    /// The slot its deploy record holds (free placement put several body
    /// deployables in one cell, so the triple stopped being unique).
    pub loc: u8,
    /// Its deploy record's pose, copied when it was placed — reach, warmth
    /// and the spill are measured to where the box actually stands, and the
    /// warmth scan runs per player per tick, too hot to look the record up.
    pub pose: Pose,
    /// Who placed it. Sim-side only, and — unlike a door — **not** an
    /// access check: see `inventory::CONT_BOX`. Kept because the spill a
    /// broken box leaves has to belong to someone, the way a corpse's bag
    /// does.
    pub owner: u32,
    pub items: [ItemStack; BOX_SLOTS],
}

impl Default for BoxRec {
    fn default() -> Self {
        Self {
            cx: 0,
            cz: 0,
            level: 0,
            loc: 0,
            pose: Pose::CENTRE,
            owner: 0,
            items: [ItemStack::default(); BOX_SLOTS],
        }
    }
}

impl BoxRec {
    pub fn is_empty(&self) -> bool {
        self.items.iter().all(|s| s.count == 0)
    }

    /// Where it stands, world XZ.
    pub fn xz(&self) -> (f32, f32) {
        crate::footprint::centre(self.cx, self.cz, self.pose)
    }
}

/// Pack a box's grid address into the one container handle the move
/// command carries. `cx`/`cz` are bounded by `MAX_BUILD_COORD` (2048, so
/// eleven bits each: 16..27 and 4..15), `level` by `MAX_BUILD_SOCKETS` (16,
/// four bits) and the body slot `loc` by its four wire bits, which ride at
/// 27..31 — so slot 0, the one every box had before free placement put
/// several in a cell, packs exactly as it always did.
///
/// Deliberately **not** `gather::cell_key`: that one packs `cx << 16 | cz`
/// and spends all 32 bits on the pair, leaving nowhere for the level. A
/// box on a second storey is a box, so the level is part of the address.
pub fn box_key(cx: u16, cz: u16, level: u8, loc: u8) -> u32 {
    ((loc as u32 & 0xF) << 27) | ((cx as u32) << 16) | ((cz as u32) << 4) | (level as u32 & 0xF)
}

/// The address a box handle packs, `(cx, cz, level, loc)` — [`box_key`]'s
/// inverse, for the verbs that name a place rather than a container.
pub fn box_addr(key: u32) -> (u16, u16, u8, u8) {
    (
        ((key >> 16) & 0x7FF) as u16,
        ((key >> 4) & 0x7FF) as u16,
        (key & 0xF) as u8,
        ((key >> 27) & 0xF) as u8,
    )
}

/// The contents of every standing box, plus the spill buffer a removal
/// hands to `world.rs`. Boxed inside `Deploys` — `MAX_BOXES * BOX_SLOTS`
/// stacks is 0.7 MB of fixed capacity and `World` is built on the stack
/// (`ShardCore::new`, every wire test) where it is already tight, so this
/// takes the same one-allocation-at-construction posture `Backpacks`
/// takes for exactly the same reason. Nothing here allocates in the tick
/// (wall 2).
pub struct BoxStore {
    /// Boxed via [`crate::boxed_array`] since `ItemStack` grew `cond`:
    /// `Box::new(BoxStore::new())` materialises the whole struct in a
    /// frame first, and a store of full records crosses the
    /// wasm shadow-stack line `CLAUDE.md`'s trap entry measures — the
    /// symptom is `test_parity_wasm` dying as an out-of-bounds read with
    /// every native test green.
    entries: Box<[BoxRec; MAX_BOXES]>,
    len: usize,
    /// Oven state, index-aligned to `entries` (`oven.rs`). Every
    /// container carries a row and a storage box's says `ARCH_BOX`, which
    /// is how `is_converter` answers without a second lookup.
    ///
    /// A parallel array for `bag_ready`'s reason, one layer down: the box
    /// record is what the container-sync message is built from, so a burn
    /// timer and its cook counters may not ride on it — the client
    /// draws a fire, it does not adjudicate one. Kept aligned by the two
    /// places that can move a box: the insert in `place_deploy` and the
    /// swap-remove in `remove_at`. Boxed with `entries`, for its reason.
    ovens: Box<[crate::oven::OvenState; MAX_BOXES]>,
    /// Contents of boxes removed this tick, awaiting a ground bag.
    /// `drop_deploy` is reached from decay and from a raid and holds
    /// neither the bag store nor the clock, so it parks the record here
    /// and `World::step` stands the bag up before the tick ends.
    spill: [BoxRec; MAX_BOX_SPILL_PER_TICK],
    spill_len: usize,
}

impl BoxStore {
    fn new() -> Self {
        Self {
            entries: crate::boxed_array(BoxRec::default()),
            len: 0,
            ovens: crate::boxed_array(crate::oven::OvenState::default()),
            spill: [BoxRec::default(); MAX_BOX_SPILL_PER_TICK],
            spill_len: 0,
        }
    }
}

/// The placed-deployable store: dense, insertion-ordered, plus the dense
/// hearth list the claim checks and the sweep scan, and the dense box list
/// the move verb resolves against. Removal swap-removes (decay order is
/// the sweep cursor's, deterministic); the wire layer restarts in-progress
/// sync walks on any removal.
pub struct Deploys {
    /// Boxed, like every large array here, so `Deploys::new` never puts
    /// one in a stack frame — [`crate::boxed_array`] has the measurement
    /// and the wasm failure it prevents.
    entries: Box<[DeployRec; MAX_DEPLOYS]>,
    len: usize,
    /// Bag respawn cooldowns, index-aligned to `entries`: the first tick
    /// `entries[i]` may be woken on again. Meaningless for every archetype
    /// that is not `ARCH_BAG`, and zero for a fresh one — `0` is "ready from
    /// the first tick", not a sentinel.
    ///
    /// A parallel array rather than a field on `DeployRec`, and that is a
    /// wire decision rather than a layout preference: `DeployRec` is the
    /// struct the deploy-sync packet mirrors, so eight bytes of sim-only
    /// timer on it would ride 24-deep in `EventMsg::DeploySync` and grow the
    /// client's event enum by 192 bytes it can never read. The client draws
    /// a bag; it does not adjudicate one. Kept aligned by `insert` and by
    /// `remove_at`, whose swap-remove moves both halves together.
    bag_ready: Box<[u64; MAX_DEPLOYS]>,
    /// When each entry was placed, index-aligned to `entries` — the
    /// pickup window's clock. A parallel array for `bag_ready`'s reason,
    /// stated one field up: `DeployRec` is what the deploy-sync packet
    /// mirrors.
    placed: Box<[u64; MAX_DEPLOYS]>,
    hearths: Box<[HearthRec; MAX_HEARTHS]>,
    hearth_count: usize,
    /// The box contents, on the heap. Same wire decision as `bag_ready`
    /// above and the same one as the hearth list: `DeployRec` is what the
    /// deploy-sync packet mirrors, so a box's stacks may not ride
    /// on it.
    boxes: Box<BoxStore>,
    /// The code locks bolted onto doors (lock v1, `lock.rs`). Third store
    /// with the same justification as the two above, and the strongest
    /// case of the three: a lock carries two codes, two remembered lists
    /// and two tick counters, none of which a client may see.
    ///
    /// Not `Box<Locks>` — `Locks` boxes its own array, for the shadow-stack
    /// reason its doc comment records.
    locks: Locks,
    /// The vending machines' offers (`shop.rs`), keyed by the machine's box
    /// address like a lock is keyed by its door's. Dropped with the machine
    /// in [`Deploys::remove_at`].
    shops: crate::shop::Shops,
    /// The auto turrets' authorize lists (`turret.rs`), keyed and dropped
    /// like `shops`; a turret whose list is its owner alone has none.
    turrets: crate::turret::TurretRecs,
    /// The wires and the batteries' charges (`power.rs`), keyed by place;
    /// a part's go with it in [`Deploys::remove_at`].
    power: crate::power::PowerStore,
    /// The privilege volumes, cached per hearth — the shape the upkeep
    /// sweep's coverage questions read (`claim::ClaimCache`, whose doc
    /// carries the determinism and bounds arguments whole). Derived state
    /// like `Pieces::cols`: never hashed, never saved, rebuilt by
    /// [`Deploys::refresh_claims`] when the stamps below say it is stale.
    claim: Box<crate::claim::ClaimCache>,
    /// Bumped by every hearth add, removal and restore — `Pieces::gen`'s
    /// twin for the hearth list, and like it derived-cache plumbing
    /// rather than state: never hashed, never saved, deterministic
    /// anyway (every bump site is stream-ordered).
    hearth_gen: u64,
    /// Stocked hearths destroyed this tick, awaiting [`grieve`] — the box
    /// spill's shape and its reason: the removal path holds neither the
    /// build table nor the clock. Empty at every tick boundary, so it is
    /// neither hashed nor saved.
    grief: [GriefRec; MAX_GRIEF_PER_TICK],
    grief_len: usize,
}

impl Deploys {
    pub fn new() -> Self {
        Self {
            entries: crate::boxed_array(DeployRec::default()),
            len: 0,
            bag_ready: crate::boxed_array(0),
            placed: crate::boxed_array(0),
            hearths: crate::boxed_array(HearthRec::default()),
            hearth_count: 0,
            boxes: Box::new(BoxStore::new()),
            locks: Locks::new(),
            shops: crate::shop::Shops::new(),
            turrets: crate::turret::TurretRecs::new(),
            power: crate::power::PowerStore::new(),
            claim: crate::claim::ClaimCache::new(),
            hearth_gen: 0,
            grief: [GriefRec::default(); MAX_GRIEF_PER_TICK],
            grief_len: 0,
        }
    }

    /// Rebuild the claim cache if a piece or a hearth changed since it
    /// was last built. Called from exactly one place — the top of
    /// [`upkeep_sweep`], the fixed point in the tick the determinism
    /// argument in `claim.rs` names — and from the gates.
    pub(crate) fn refresh_claims(&mut self, pieces: &Pieces) {
        if self
            .claim
            .fresh_for(pieces.footprint_gen(), self.hearth_gen)
        {
            return;
        }
        let hg = self.hearth_gen;
        self.claim.rebuild(
            pieces,
            &self.hearths[..self.hearth_count],
            pieces.footprint_gen(),
            hg,
        );
    }

    /// Graded pieces on hearth `hi`'s cached claim volume — what its rent
    /// is priced on (upkeep v2, `upkeep::tax`). Same freshness contract as
    /// [`Deploys::hearth_covers`].
    pub(crate) fn claim_graded(&self, hi: usize) -> u32 {
        self.claim.graded(hi)
    }

    /// Whether hearth `hi`'s **cached** claim volume covers the planar
    /// point — the upkeep sweep's coverage question, and since the cache
    /// landed the only coverage question the sweep asks: the base's own
    /// shape, not a circle. Callers hold the cache fresh via
    /// [`Deploys::refresh_claims`].
    pub fn hearth_covers(&self, hi: usize, x: f32, z: f32) -> bool {
        self.claim.covers(hi, x, z)
    }

    /// The hearth whose crew `id` is on and whose **cached** claim volume
    /// covers the planar point — "am I standing in my own base, and which
    /// one", the crew HUD vital's question (NOW §0up 3). Where two of your
    /// claims overlap, `prefer` answers while it still qualifies — the
    /// caller passes the hearth the client last heard about, the one its
    /// panel shows — so a periodic push never re-points an open panel at
    /// the other; failing that, the hearth whose body (`hearth_xz`, not
    /// its cell's centre) stands nearest the point.
    ///
    /// Read-only and outside the tick: the server asks it after
    /// `World::tick`, against the cache the sweep just refreshed, which is
    /// [`upkeep::bill`](crate::upkeep::bill)'s contract too.
    pub fn crew_hearth_at(
        &self,
        x: f32,
        z: f32,
        id: u32,
        prefer: Option<(u16, u16, u8)>,
    ) -> Option<usize> {
        let mut best: Option<(usize, f32)> = None;
        for (hi, h) in self.hearths().iter().enumerate() {
            if !h.crew.contains(id) || !self.hearth_covers(hi, x, z) {
                continue;
            }
            if prefer == Some((h.cx, h.cz, h.level)) {
                return Some(hi);
            }
            let (hx, hz) = self.hearth_xz(h);
            let d2 = (hx - x) * (hx - x) + (hz - z) * (hz - z);
            if best.is_none_or(|(_, b)| d2 < b) {
                best = Some((hi, d2));
            }
        }
        best.map(|(hi, _)| hi)
    }

    /// Whose ground the planar point is, for the BUILDING BLOCKED chip:
    /// `(yours, blocked)` — inside the claim of a crew `id` is on, and inside
    /// one it is not on. `blocked` is `claim::foreign_claim`'s answer off the
    /// cache, so it wins where both are true. Same contract as
    /// [`Deploys::crew_hearth_at`].
    pub fn claim_at(&self, x: f32, z: f32, id: u32) -> (bool, bool) {
        let (mut yours, mut blocked) = (false, false);
        for (hi, h) in self.hearths().iter().enumerate() {
            if self.hearth_covers(hi, x, z) {
                if h.crew.contains(id) {
                    yours = true;
                } else {
                    blocked = true;
                }
            }
        }
        (yours, blocked)
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn entries(&self) -> &[DeployRec] {
        &self.entries[..self.len]
    }

    /// The live half of `bag_ready`, index-aligned to `entries()`. Read by
    /// `state_hash` (it is sim state) and by the gates that assert a bag was
    /// actually spent.
    pub fn bag_ready(&self) -> &[u64] {
        &self.bag_ready[..self.len]
    }

    /// The live half of `placed`, index-aligned to `entries()`. Sim state
    /// like `bag_ready`, and read by `state_hash` and `worldsave` for the
    /// same reason.
    pub fn placed(&self) -> &[u64] {
        &self.placed[..self.len]
    }

    /// The tick entry `i` was placed on. A stale index reads 0 —
    /// "placed at tick 0", long out of its window, which is the safe
    /// direction because it refuses rather than refunds.
    pub fn placed_at(&self, i: usize) -> u64 {
        if i >= self.len {
            return 0;
        }
        self.placed[i]
    }

    pub fn hearths(&self) -> &[HearthRec] {
        &self.hearths[..self.hearth_count]
    }

    /// Every player id this store files a thing under, through `f`: each
    /// deployable's owner (a bag's is whose bag it is), each cupboard's owner
    /// and crew, each box's owner, each lock's owner, auth and guests, each
    /// turret's list (`World::remap_player_ids`).
    pub fn map_ids(&mut self, f: &mut impl FnMut(u32) -> u32) {
        for d in self.entries[..self.len].iter_mut() {
            d.owner = f(d.owner);
        }
        for h in self.hearths[..self.hearth_count].iter_mut() {
            h.owner = f(h.owner);
            h.crew.map_ids(f);
        }
        for b in self.boxes.entries[..self.boxes.len].iter_mut() {
            b.owner = f(b.owner);
        }
        for l in self.locks.entries[..self.locks.len].iter_mut() {
            l.owner = f(l.owner);
            l.auth.map_ids(f);
            l.guests.map_ids(f);
        }
        self.turrets.map_ids(f);
    }

    /// Where hearth `h` stands: its deploy record's centre, or its cell's
    /// centre for a hearth record with no deploy record under it (a test
    /// fixture's bare hearth).
    pub fn hearth_xz(&self, h: &HearthRec) -> (f32, f32) {
        match self.find(h.cx, h.cz, h.level, h.loc) {
            Some(d) => d.xz(),
            None => cell_center(h.cx, h.cz),
        }
    }

    /// Stand a hearth at an address with no placement rules applied.
    /// **Fixtures only**, for `Pieces::insert_for_test`'s reason.
    #[cfg(test)]
    pub(crate) fn push_hearth_for_test(&mut self, cx: u16, cz: u16, level: u8, owner: u32) {
        self.hearths[self.hearth_count] = HearthRec {
            cx,
            cz,
            level,
            loc: LOC_PLANE,
            owner,
            stock: [0; HEARTH_STOCK_ROWS],
            crew: CrewList::of(owner),
        };
        self.hearth_count += 1;
        self.hearth_gen += 1;
    }

    /// [`Deploys::push_hearth_for_test`] with the deploy record under it
    /// (the probe fixture's hearth row, 0) standing at `pose` in its cell,
    /// so [`Deploys::hearth_xz`] reads the body and not the cell's centre.
    /// **Fixtures only**, for the same reason.
    #[cfg(test)]
    pub(crate) fn stand_hearth_for_test(&mut self, cx: u16, cz: u16, pose: Pose, owner: u32) {
        assert!(self.insert(
            DeployRec {
                cx,
                cz,
                level: 0,
                loc: LOC_PLANE,
                pose,
                row: 0,
                owner,
                hp: 100,
                ..DeployRec::default()
            },
            0,
        ));
        self.push_hearth_for_test(cx, cz, 0, owner);
    }

    /// The hearth records, writable. **Tests and fixtures only** — every
    /// live path reaches a crew through `crew_op`, which is where the
    /// rights checks are; a second writer would be a second place for
    /// "may this hand change this list" to be decided.
    #[cfg(test)]
    pub(crate) fn hearths_mut(&mut self) -> &mut [HearthRec] {
        &mut self.hearths[..self.hearth_count]
    }

    /// Put `to` on every hearth crew and lock list that `from` is on, and
    /// returns how many of each. **Operator recovery only**, run offline
    /// on a copy of a world file (`examples/base_of.rs`): a player who
    /// played a session as a guest by mistake gets that base back under
    /// their wallet's body. Every live path still goes through `crew_op`.
    pub fn grant_like(&mut self, from: u32, to: u32) -> (usize, usize) {
        let mut hearths = 0;
        for h in self.hearths[..self.hearth_count].iter_mut() {
            if h.crew.contains(from) && !h.crew.contains(to) {
                h.crew.add(to);
                hearths += 1;
            }
        }
        let mut locks = 0;
        let n = self.locks.len;
        for l in self.locks.entries[..n].iter_mut() {
            if l.auth.contains(from) && !l.auth.contains(to) {
                l.auth.add(to);
                locks += 1;
            }
        }
        (hearths, locks)
    }

    /// The live box records. Read by `state_hash` (contents are sim
    /// state) and by the gates.
    pub fn boxes(&self) -> &[BoxRec] {
        &self.boxes.entries[..self.boxes.len]
    }

    /// Boot-only (`World::clamp_conditions`).
    pub(crate) fn boxes_mut(&mut self) -> &mut [BoxRec] {
        &mut self.boxes.entries[..self.boxes.len]
    }

    /// The live code locks. Read by `state_hash` (a code and a remembered
    /// list are sim state as much as a box's contents are), by
    /// `worldsave`, and by the gates.
    pub fn locks(&self) -> &[LockRec] {
        self.locks.entries()
    }

    /// Whether the lock at this address is a key lock. The wire's
    /// `DeployRec::keyed`, read at encode.
    pub fn lock_keyed(&self, cx: u16, cz: u16, level: u8, loc: u8) -> bool {
        self.locks
            .find(cx, cz, level, loc)
            .is_some_and(|l| l.is_key())
    }

    /// The vending machines' offers (`shop.rs`). Read by `state_hash`, by
    /// `worldsave` and by the server's shop view.
    pub fn shops(&self) -> &crate::shop::Shops {
        &self.shops
    }

    pub(crate) fn shops_mut(&mut self) -> &mut crate::shop::Shops {
        &mut self.shops
    }

    /// Replace the offers from a decoded world save. Boot-only.
    pub(crate) fn restore_shops(&mut self, recs: &[crate::shop::ShopRec]) {
        self.shops.restore(recs);
    }

    pub fn turret_recs(&self) -> &crate::turret::TurretRecs {
        &self.turrets
    }

    pub(crate) fn turret_recs_mut(&mut self) -> &mut crate::turret::TurretRecs {
        &mut self.turrets
    }

    /// Replace the turrets' lists from a decoded world save. Boot-only.
    pub(crate) fn restore_turrets(&mut self, recs: &[crate::turret::TurretRec]) {
        self.turrets.restore(recs);
    }

    pub fn power(&self) -> &crate::power::PowerStore {
        &self.power
    }

    pub(crate) fn power_mut(&mut self) -> &mut crate::power::PowerStore {
        &mut self.power
    }

    /// Replace the wires and charges from a decoded world save. Boot-only.
    pub(crate) fn restore_power(
        &mut self,
        wires: &[crate::power::WireRec],
        cells: &[crate::power::CellRec],
    ) {
        self.power.restore(wires, cells);
    }

    /// Write the two mirror bits of `entries[i]` from the lock store's
    /// verdict. `World::rebuild_doors` is the only caller and the doc
    /// there is the argument; it exists as a method because `entries` is
    /// private and a load must not be able to set them independently of
    /// each other (`has_lock == false` implies `locked == false`).
    pub(crate) fn set_lock_mirror(&mut self, i: usize, has_lock: bool, locked: bool) {
        self.entries[i].has_lock = has_lock;
        self.entries[i].locked = has_lock && locked;
    }

    /// Whether the lock at this address (if any) lets `id` work the leaf.
    /// **The one access question**, so `use_door`, the client's own mirror
    /// and any later container check all read the same answer.
    pub fn lock_passes(&self, cx: u16, cz: u16, level: u8, loc: u8, id: u32) -> bool {
        self.locks.passes(cx, cz, level, loc, id)
    }

    /// Replace every store from a decoded world save. Boot-only
    /// (`worldsave.rs`).
    ///
    /// Seven arrays because the store is seven arrays, and the file writes
    /// each parallel one inline on the record it belongs to — so the one
    /// invariant worth stating is the one the caller has to hold up:
    /// `ready` is index-aligned to `recs` and `ovens` to `boxes`, exactly
    /// as the fields they land in are index-aligned to their entries. A
    /// shorter `ready` leaves the tail at zero, which reads as "ready from
    /// the first tick" and not as a sentinel, so the failure would be
    /// silently generous bags rather than a panic. The decoder writes them
    /// as one record and cannot produce that; the `debug_assert`s are here
    /// so a second caller cannot either.
    ///
    /// The argument count is over clippy's line and stays that way rather
    /// than being bundled into a struct: every one of these is a decoded
    /// slice the caller already has laid out separately, and a wrapper
    /// would be a type that exists for one call site and hides which
    /// slices have to be aligned to which.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn restore(
        &mut self,
        recs: &[DeployRec],
        ready: &[u64],
        placed: &[u64],
        hearths: &[HearthRec],
        boxes: &[BoxRec],
        ovens: &[crate::oven::OvenState],
        locks: &[LockRec],
    ) {
        debug_assert_eq!(recs.len(), ready.len(), "bag_ready must be index-aligned");
        self.len = recs.len().min(MAX_DEPLOYS);
        self.entries[..self.len].copy_from_slice(&recs[..self.len]);
        self.bag_ready[..self.len].copy_from_slice(&ready[..self.len]);
        self.placed[..self.len].copy_from_slice(&placed[..self.len]);
        self.hearth_count = hearths.len().min(MAX_HEARTHS);
        self.hearths[..self.hearth_count].copy_from_slice(&hearths[..self.hearth_count]);
        // The loaded list replaced the live one wholesale; the bump makes
        // the first sweep after a load rebuild the claim cache.
        self.hearth_gen += 1;
        debug_assert_eq!(boxes.len(), ovens.len(), "oven state must be index-aligned");
        self.boxes.len = boxes.len().min(MAX_BOXES);
        self.boxes.entries[..self.boxes.len].copy_from_slice(&boxes[..self.boxes.len]);
        self.boxes.ovens[..self.boxes.len].copy_from_slice(&ovens[..self.boxes.len]);
        self.locks.len = locks.len().min(MAX_LOCKS);
        self.locks.entries[..self.locks.len].copy_from_slice(&locks[..self.locks.len]);
        // The spill list is within-tick scratch (`BoxStore`), never state:
        // a save taken between ticks cannot hold one, and a load must not
        // leave a stale one for `World::step` to stand a bag up from.
        self.boxes.spill_len = 0;
    }

    /// The live oven states, index-aligned to `boxes()`. Read by
    /// `state_hash` (a burn timer is sim state), by `worldsave.rs`, and
    /// by the gates.
    pub fn oven_states(&self) -> &[crate::oven::OvenState] {
        &self.boxes.ovens[..self.boxes.len]
    }

    /// The two halves an oven step writes, as live slices. One call
    /// rather than two accessors because a step reads a box's slots and
    /// writes its state in the same breath, and handing them out
    /// separately would be handing out two `&mut` to one store.
    pub(crate) fn oven_parts_mut(&mut self) -> (&mut [BoxRec], &mut [crate::oven::OvenState]) {
        let n = self.boxes.len;
        (&mut self.boxes.entries[..n], &mut self.boxes.ovens[..n])
    }

    /// Resolve a packed address to a container index whose state says
    /// **converter** — an oven or a recycler, the two things a use press
    /// switches on. `box_index`'s filter, and the whole of what `world.rs`
    /// needs to route a use press between the door verb and the oven
    /// verb: the two never share an address (a door lives on a doorway's
    /// edge, an oven on the plane), so the routing is a lookup and not a
    /// guess about what the player aimed at.
    ///
    /// A plain storage box is deliberately excluded and that is the whole
    /// filter: pressing E at a box opens the container panel, and a box
    /// that answered here would have a switch nothing in the sim reads.
    pub fn oven_index(&self, key: u32) -> Option<usize> {
        self.box_index(key)
            .filter(|&i| self.boxes.ovens[i].is_converter())
    }

    /// Resolve a packed address to a container index that is a **research
    /// table** (research table v1) — `oven_index`'s filter for the third
    /// thing a use press switches. The table is not a converter, so the two
    /// lookups can never both answer for one address, and `world.rs` asks
    /// this one first without either shadowing the other.
    pub fn table_index(&self, key: u32) -> Option<usize> {
        self.box_index(key)
            .filter(|&i| self.boxes.ovens[i].arch == ARCH_RESEARCH)
    }

    /// Resolve a packed address to a container index that is a **vending
    /// machine** (`shop.rs`) — `table_index`'s filter for the shop verb.
    pub fn vending_index(&self, key: u32) -> Option<usize> {
        self.box_index(key)
            .filter(|&i| self.boxes.ovens[i].arch == ARCH_VENDING)
    }

    /// [`Self::vending_index`] for an auto turret.
    pub fn turret_index(&self, key: u32) -> Option<usize> {
        self.box_index(key)
            .filter(|&i| self.boxes.ovens[i].arch == ARCH_TURRET)
    }

    /// Resolve a packed box address to an index into `boxes()`, or `None`
    /// when no box stands there. The index is transient — swap-remove
    /// invalidates it — which is exactly why the handle on the wire is the
    /// address and never this.
    ///
    /// Handle 0 is not a box, here or anywhere: it is what every layer
    /// already says when it means *no container open* (`bridge.rs`'s
    /// "nothing is open", `core.rs`'s server-side close, `CONT_SELF`'s
    /// zeroed handle field). `box_key(0, 0, 0, 0)` packs to 0 and would
    /// otherwise be a real address, so the two readings collide on one
    /// cell — and the client, unable to tell them apart, has to refuse a
    /// ground handle of 0 outright. The collision is closed on both sides
    /// the way `Backpacks` already closes it: **the handle is never
    /// minted** (`place_deploy` refuses a box at that address with
    /// `REFUSE_D_SPOT`, as `next_id: 1` refuses it for bags) and **the
    /// decode guards it** (here, as `index_of_id` does). Either half alone
    /// leaves one side unable to trust the other.
    pub fn box_index(&self, key: u32) -> Option<usize> {
        if key == 0 {
            return None;
        }
        self.boxes.entries[..self.boxes.len]
            .iter()
            .position(|b| box_key(b.cx, b.cz, b.level, b.loc) == key)
    }

    /// How many slots box `i` has ([`box_slots`]); none past the store.
    pub fn box_width(&self, i: usize) -> usize {
        if i >= self.boxes.len {
            return 0;
        }
        box_slots(self.boxes.ovens[i].arch)
    }

    /// One slot of box `i`. Total: an index or slot out of range reads
    /// empty, the same posture `Backpacks::slot` takes, so a stale address
    /// can never panic the sim thread.
    pub fn box_slot(&self, i: usize, s: usize) -> ItemStack {
        if s >= self.box_width(i) {
            return ItemStack::default();
        }
        self.boxes.entries[i].items[s]
    }

    /// Write one slot of box `i`. Total in the same way: out of range
    /// writes nothing.
    pub fn set_box_slot(&mut self, i: usize, s: usize, stack: ItemStack) {
        if s >= self.box_width(i) {
            return;
        }
        self.boxes.entries[i].items[s] = stack;
    }

    /// Set box `i`'s water tank, a planter's or a catcher's (`farm.rs`).
    /// Total like [`Self::set_box_slot`], and it writes nothing into any
    /// other container, whose tank the save refuses.
    pub fn set_box_water(&mut self, i: usize, water: u32) {
        if i < self.boxes.len && crate::oven::OvenState::arch_has_tank(self.boxes.ovens[i].arch) {
            self.boxes.ovens[i].water = water;
        }
    }

    /// Planar distance from a box to a player, against [`STATION_REACH_M`].
    /// The storey and the line are `reach.rs`'s, asked after this.
    pub fn box_in_reach(&self, i: usize, p: &Player) -> bool {
        if i >= self.boxes.len {
            return false;
        }
        let (bx, bz) = self.boxes.entries[i].xz();
        let (px, pz) = player_xz(p);
        let (dx, dz) = (bx - px, bz - pz);
        dx * dx + dz * dz <= STATION_REACH_M * STATION_REACH_M
    }

    /// How many spills this tick's removals left. Read once per tick by
    /// `World::step`, which owns the bag store and the clock.
    pub fn box_spill_len(&self) -> usize {
        self.boxes.spill_len
    }

    /// One parked spill. Read by value — the caller stands a bag up from
    /// it and never holds a reference into the store.
    pub fn box_spill_at(&self, i: usize) -> BoxRec {
        if i >= self.boxes.spill_len {
            return BoxRec::default();
        }
        self.boxes.spill[i]
    }

    /// Empty the spill buffer, after `World::step` has stood every parked
    /// record up. Separate from the reads so a spill is drained exactly
    /// once and never half-drained by an early return.
    pub fn clear_box_spill(&mut self) {
        self.boxes.spill_len = 0;
    }

    pub fn find(&self, cx: u16, cz: u16, level: u8, loc: u8) -> Option<&DeployRec> {
        self.entries[..self.len]
            .iter()
            .find(|d| d.cx == cx && d.cz == cz && d.level == level && d.loc == loc)
    }

    /// Write entry `i`'s `open` bit — a switch's position (`power::toggle`).
    pub(crate) fn set_open_at(&mut self, i: usize, open: bool) {
        if i < self.len {
            self.entries[i].open = open;
        }
    }

    /// The store index of the deployable at an address — `Pieces`'
    /// `find_index`, for the same reason: `find` hands out a reference the
    /// borrow checker will not let a mutation follow. The address is
    /// shared with the piece store by design (a door and its doorway have
    /// one address), so the caller has already decided which store it
    /// means; this one never guesses.
    pub(crate) fn find_index(&self, cx: u16, cz: u16, level: u8, loc: u8) -> Option<usize> {
        self.entries[..self.len]
            .iter()
            .position(|d| d.cx == cx && d.cz == cz && d.level == level && d.loc == loc)
    }

    /// Write entry `i`'s hp alone — the repair verb's write (`build.rs`).
    /// `Pieces::set_hp`'s twin, and the upkeep clock is untouched for its
    /// reason: materials are not rent. Until this existed every hp write
    /// on a deployable was a direct field poke inside this module, which
    /// is why the verb could not reach a door from outside it.
    pub(crate) fn set_hp(&mut self, i: usize, hp: u16) {
        self.entries[i].hp = hp;
    }

    /// ⚠ Every runtime caller must push `EV_DEPLOY_PLACED` for what it
    /// inserted (`place_deploy` does; `stand_authored` is boot-only). The
    /// server's deploy walk reads tail-down and never re-derives an append,
    /// so the broadcast is the only way a record placed mid-walk reaches a
    /// client.
    pub(crate) fn insert(&mut self, rec: DeployRec, tick: u64) -> bool {
        if self.len == MAX_DEPLOYS {
            return false;
        }
        self.entries[self.len] = rec;
        // A bag is born ready: place one and the next death is answered.
        self.bag_ready[self.len] = 0;
        self.placed[self.len] = tick;
        self.len += 1;
        true
    }

    /// **Offline only** (`server/examples/sweep_fires.rs`, a stopped
    /// shard's save copy; never the tick): remove every unlit camp fire
    /// `owned` names that no stocked hearth covers, and what was in it with
    /// it (no bag: 2,000 bags would overflow `MAX_BACKPACKS`). Wandering
    /// agents left 2,005 of these and the island's container store
    /// (`MAX_BOXES`) refused every furnace; `SCALE.md`. The count removed.
    pub fn sweep_loose_fires(
        &mut self,
        dc: &DeployContent,
        pieces: &Pieces,
        owned: impl Fn(u32) -> bool,
    ) -> usize {
        self.refresh_claims(pieces);
        let mut n = 0;
        for i in (0..self.len).rev() {
            let rec = self.entries[i];
            if dc.defs[rec.row as usize].arch != ARCH_FIRE || !owned(rec.owner) {
                continue;
            }
            let lit = self
                .box_index(box_key(rec.cx, rec.cz, rec.level, rec.loc))
                .is_some_and(|b| self.boxes.ovens[b].lit);
            let (x, z) = rec.place_xz(pieces.cols());
            if lit || self.covering_hearth(x, z).is_some() {
                continue;
            }
            self.remove_at(i, dc);
            self.boxes.spill_len = 0;
            n += 1;
        }
        n
    }

    /// Swap-remove entry `i`; drops the hearth record too when the entry
    /// was a hearth. The caller announces the removal event.
    fn remove_at(&mut self, i: usize, dc: &DeployContent) {
        let rec = self.entries[i];
        self.len -= 1;
        self.entries[i] = self.entries[self.len];
        // Every half moves together or a parallel array stops describing
        // the record it is indexed against.
        self.bag_ready[i] = self.bag_ready[self.len];
        self.placed[i] = self.placed[self.len];
        if dc.defs[rec.row as usize].arch == ARCH_HEARTH {
            if let Some(h) = self.hearths[..self.hearth_count]
                .iter()
                .position(|h| h.cx == rec.cx && h.cz == rec.cz && h.level == rec.level)
            {
                // A hearth with anything in it leaves a receipt (upkeep
                // v2's grief protection): parked here, spent by `grieve` at
                // the end of the tick. An empty one parks nothing, which is
                // also why a pickup — refused on a stocked hearth — never
                // buys a base time.
                let hr = self.hearths[h];
                if hr.stock.iter().any(|&u| u > 0) && self.grief_len < MAX_GRIEF_PER_TICK {
                    self.grief[self.grief_len] = GriefRec {
                        cx: hr.cx,
                        cz: hr.cz,
                        stock: hr.stock,
                    };
                    self.grief_len += 1;
                }
                self.hearth_count -= 1;
                self.hearths[h] = self.hearths[self.hearth_count];
                // The cache row moves with the record it describes —
                // mid-tick, before any rebuild, a query for hearth `h`
                // must not read the removed hearth's volume.
                self.claim.hearth_swap_remove(h, self.hearth_count);
                self.hearth_gen += 1;
            }
        }
        // A power part's wires and its charge (`power.rs`): the next part
        // placed here starts unwired.
        if crate::power::is_part(dc.defs[rec.row as usize].arch) {
            self.power
                .forget(box_key(rec.cx, rec.cz, rec.level, rec.loc));
        }
        if holds_items(dc.defs[rec.row as usize].arch) {
            // A vending machine's offers go with it (raid, decay, pickup):
            // the next machine at this address starts with none.
            self.shops
                .drop_key(box_key(rec.cx, rec.cz, rec.level, rec.loc));
            // And a turret's list: the next one placed here starts fresh.
            self.turrets
                .drop_key(box_key(rec.cx, rec.cz, rec.level, rec.loc));
            if let Some(b) = self.box_index(box_key(rec.cx, rec.cz, rec.level, rec.loc)) {
                let bx = self.boxes.entries[b];
                self.boxes.len -= 1;
                let last = self.boxes.len;
                self.boxes.entries[b] = self.boxes.entries[last];
                self.boxes.entries[last] = BoxRec::default();
                // Both halves move together, or the oven states stop
                // describing the containers they are indexed against —
                // `bag_ready`'s invariant one store down.
                self.boxes.ovens[b] = self.boxes.ovens[last];
                self.boxes.ovens[last] = crate::oven::OvenState::default();
                // What was inside outlives the box. Parked rather than
                // dropped where it stands, because this path is reached
                // from decay and from a raid and holds neither the bag
                // store nor the clock; `World::step` drains it this same
                // tick. An empty box parks nothing — `stand_up` would
                // refuse it anyway, and a full buffer is then never spent
                // on boxes that had nothing in them.
                if !bx.is_empty() && self.boxes.spill_len < MAX_BOX_SPILL_PER_TICK {
                    self.boxes.spill[self.boxes.spill_len] = bx;
                    self.boxes.spill_len += 1;
                }
            }
        }
    }

    /// First hearth (list order) with any stock whose **cached claim
    /// volume** covers the planar point — the deployable half of the
    /// sweep's coverage test, asked of the base's own shape rather than
    /// `HEARTH_RADIUS_M` since the cache landed. An empty hearth covers
    /// nothing (itself included), unchanged from the circle days; stock
    /// is read live because the piece half of the same sweep spends it
    /// between visits, and geometry is the cache's because nothing inside
    /// a sweep visit moves structure.
    fn covering_hearth(&self, x: f32, z: f32) -> Option<usize> {
        (0..self.hearth_count).find(|&hi| {
            self.hearths[hi].stock.iter().any(|&s| s != 0) && self.hearth_covers(hi, x, z)
        })
    }

    /// Whether a *foreign* hearth's **legacy circle** claims the planar
    /// point. No verb asks this any more — placement, upgrade, repair and
    /// the sweep all answer to the base's own volume (`claim.rs`) — and
    /// it survives as the crew tests' probe: pure who-is-on-the-list
    /// semantics with the simplest geometry there is.
    pub fn foreign_claim(&self, x: f32, z: f32, placer: u32) -> bool {
        let r2 = HEARTH_RADIUS_M * HEARTH_RADIUS_M;
        self.hearths[..self.hearth_count].iter().any(|h| {
            // The crew, not the owner (hearth crew v1). This one line is
            // the whole of "a base can be shared": before it, `h.owner ==
            // placer` made every claim answer to exactly one id, which is
            // lock v0's bug living in the building system
            // (`reference/BUILDING.md` §9.1).
            if h.crew.contains(placer) {
                return false;
            }
            let (hx, hz) = cell_center(h.cx, h.cz);
            let (dx, dz) = (hx - x, hz - z);
            dx * dx + dz * dz <= r2
        })
    }

    /// Whether any placed deployable of `arch` sits within `radius_m`
    /// (planar) of the point — the craft station check, [`arch_in`] over
    /// this store.
    pub fn arch_near(&self, dc: &DeployContent, arch: u8, x: f32, z: f32, radius_m: f32) -> bool {
        arch_in(self.entries(), dc, arch, x, z, radius_m)
    }

    /// Whether any placed workbench of tier ≥ `tier` sits within
    /// `radius_m` (planar) of the point — the tiered station check
    /// (bench ladder v0). One scan rather than one `arch_near` per rung,
    /// and the ≥ is the reference's own rule: a level-3 bench crafts a
    /// level-1 recipe, so upgrading a bench never costs a verb.
    ///
    /// Every caller asks for a rung (1..=3); tier 0 is not one, and asking
    /// for it answers true.
    pub fn bench_near(&self, dc: &DeployContent, tier: u8, x: f32, z: f32, radius_m: f32) -> bool {
        self.best_bench_near(dc, x, z, radius_m) >= tier
    }

    /// The highest workbench rung within `radius_m` (planar) of the point,
    /// 0 when none stands there — [`best_bench_in`] over this store.
    pub fn best_bench_near(&self, dc: &DeployContent, x: f32, z: f32, radius_m: f32) -> u8 {
        best_bench_in(self.entries(), dc, x, z, radius_m)
    }

    fn own_bag_count(&self, dc: &DeployContent, owner: u32) -> usize {
        self.entries[..self.len]
            .iter()
            .filter(|d| d.owner == owner && dc.defs[d.row as usize].arch == ARCH_BAG)
            .count()
    }

    /// Every bag this owner has placed, as anchors, newest last — the
    /// **same filter `claim_bag` scans** and therefore the same set the
    /// death screen may offer.
    ///
    /// `out` is filled from the front and the live count returned;
    /// `BAG_CAP` is the ceiling placement already enforces
    /// (`own_bag_count` above), so a full array is a full store and never
    /// a truncation — the `break` is wall 4's cap check, not a policy.
    ///
    /// ⚠ **This is a READ, and it never spends a bag.** `claim_bag` is the
    /// verb; this is the picture of it. Keeping them apart is what lets a
    /// client be told about a bag without the world deciding it was used —
    /// the same split `the_beach_button_refuses_a_ready_bag` gates one
    /// layer up.
    ///
    /// Bounded and allocation-free: one pass of the store, one compare
    /// against `tick` per bag, and no iteration order that is not the
    /// store's own (wall 1).
    pub fn own_bags(
        &self,
        dc: &DeployContent,
        owner: u32,
        tick: u64,
        out: &mut [BagAnchor; BAG_CAP],
    ) -> usize {
        let mut n = 0;
        for (i, d) in self.entries[..self.len].iter().enumerate() {
            if d.owner != owner || dc.defs[d.row as usize].arch != ARCH_BAG {
                continue;
            }
            if n == BAG_CAP {
                break;
            }
            let left = self.bag_ready[i].saturating_sub(tick);
            let hz = crate::limits::TICK_HZ as u64;
            out[n] = BagAnchor {
                cx: d.cx,
                cz: d.cz,
                level: d.level,
                ready: left == 0,
                wait_s: left.div_ceil(hz).min(u16::MAX as u64) as u16,
            };
            n += 1;
        }
        n
    }

    /// The bag a dying player wakes on, and the cooldown that spends it.
    ///
    /// Scans `owner`'s own ready bags and returns the record of the one
    /// **nearest the point given**, planar —
    /// the body's position as it fell, so a death defending a compound wakes
    /// on the bag inside that compound rather than on one across the island
    /// ([`bag_wake_body`] stands the body on its floor). Ties go to the
    /// earlier entry, which is the store's insertion order and therefore
    /// the same on every replay of the same log.
    ///
    /// The chosen bag is *spent*: its `bag_ready` entry moves to
    /// `tick + BAG_COOLDOWN_TICKS`, and until then every scan skips it. So
    /// a player killed twice inside the cooldown wakes on a second bag if
    /// they placed one and back on the spawn ring if they did not — which
    /// is the whole reason the cooldown exists, and the reason `BAG_CAP`
    /// bounds how many answers a defender can stack.
    ///
    /// `None` means exactly one thing: no bag of this owner's is ready.
    /// The caller falls back to the ring on it.
    ///
    /// Bounded and allocation-free — one pass of the store, squared planar
    /// distance (monotone in distance, so no `sqrt` and no trig), and no
    /// iteration order that is not the store's own (wall 1).
    pub fn claim_bag(
        &mut self,
        dc: &DeployContent,
        owner: u32,
        x: f32,
        z: f32,
        tick: u64,
    ) -> Option<DeployRec> {
        let mut best: Option<(usize, f32)> = None;
        for (i, d) in self.entries[..self.len].iter().enumerate() {
            if d.owner != owner
                || dc.defs[d.row as usize].arch != ARCH_BAG
                || self.bag_ready[i] > tick
            {
                continue;
            }
            let (bx, bz) = d.xz();
            let (dx, dz) = (bx - x, bz - z);
            let d2 = dx * dx + dz * dz;
            if best.is_none_or(|(_, b)| d2 < b) {
                best = Some((i, d2));
            }
        }
        let (i, _) = best?;
        self.bag_ready[i] = tick.saturating_add(BAG_COOLDOWN_TICKS);
        Some(self.entries[i])
    }

    /// Hand `from`'s bag at `at` to `to` (`Command::GiveBag`, Rust's assign
    /// bag): the record's owner becomes `to`, and its cooldown stays where it
    /// is — a bag spent a minute ago is spent for its new owner too, or a
    /// give back and forth would be a way round `BAG_COOLDOWN_TICKS`.
    ///
    /// The first bag at that address `from` owns, by the death screen's
    /// address (`claim_bag_at`'s match). Refused, with nothing moved:
    /// [`REFUSE_D_KIND`] when no bag stands there, [`REFUSE_D_OWNER`] when
    /// the bags there are somebody else's, and [`REFUSE_D_BAG_CAP`] when `to`
    /// already has `BAG_CAP` placed — the cap placement holds, so a bag given
    /// is never one more than its new owner could have put down.
    ///
    /// Bounded and allocation-free: two passes of the store.
    pub fn give_bag(
        &mut self,
        dc: &DeployContent,
        from: u32,
        at: (u16, u16, u8),
        to: u32,
    ) -> Result<DeployRec, u32> {
        let (cx, cz, level) = at;
        let mut bag_here = false;
        let mut hit = None;
        for (i, d) in self.entries[..self.len].iter().enumerate() {
            if d.cx != cx
                || d.cz != cz
                || d.level != level
                || dc.defs[d.row as usize].arch != ARCH_BAG
            {
                continue;
            }
            bag_here = true;
            if d.owner == from {
                hit = Some(i);
                break;
            }
        }
        let Some(i) = hit else {
            return Err(if bag_here {
                REFUSE_D_OWNER
            } else {
                REFUSE_D_KIND
            });
        };
        if self.own_bag_count(dc, to) >= BAG_CAP {
            return Err(REFUSE_D_BAG_CAP);
        }
        self.entries[i].owner = to;
        Ok(self.entries[i])
    }

    /// [`Self::claim_bag`], asked for one bag by address first: the death
    /// screen's pick. A bag that is not the owner's, not a bag, or not ready
    /// falls back to the nearest ready one, so a stale or forged pick is
    /// never a way onto somebody else's bag.
    #[allow(clippy::too_many_arguments)]
    pub fn claim_bag_at(
        &mut self,
        dc: &DeployContent,
        owner: u32,
        at: (u16, u16, u8),
        x: f32,
        z: f32,
        tick: u64,
    ) -> Option<DeployRec> {
        let (cx, cz, level) = at;
        let hit = self.entries[..self.len].iter().position(|d| {
            d.cx == cx
                && d.cz == cz
                && d.level == level
                && d.owner == owner
                && dc.defs[d.row as usize].arch == ARCH_BAG
        });
        if let Some(i) = hit.filter(|&i| self.bag_ready[i] <= tick) {
            self.bag_ready[i] = tick.saturating_add(BAG_COOLDOWN_TICKS);
            return Some(self.entries[i]);
        }
        self.claim_bag(dc, owner, x, z, tick)
    }
}

impl Default for Deploys {
    fn default() -> Self {
        Self::new()
    }
}

/// Where a broken box's contents fall: where the box stood, on the floor
/// it stood on — its column's floor at its storey (`build::column_floor_y`,
/// the one floor formula, against the column's stored plate) when a plane
/// is under it, the ground otherwise. A box out on bare ground spills onto
/// the ground under it rather than a band above it.
pub fn box_drop_pos(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    b: &BoxRec,
) -> (f32, f32, f32) {
    let (x, z) = b.xz();
    let y = built_floor(seed, haven, cols, b.cx, b.cz, b.level, x, z)
        .unwrap_or_else(|| terrain::ground(seed, haven, x, z));
    (x, y, z)
}

/// The body a player wakes into on this bag: where it lies, standing on the
/// floor it lies on — a foundation's or an upper floor's top for a bag
/// inside a base, and the terrain (`Body::at`) for one out on bare ground.
/// Read off the column at the wake, so a bag is answered by what stands
/// under it now.
pub fn bag_wake_body(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    rec: &DeployRec,
) -> crate::movement::Body {
    let (x, z) = rec.xz();
    let on_plane = cols.get(rec.cx, rec.cz).plane_covers(
        rec.level,
        x - rec.cx as f32 * BUILD_CELL_M,
        z - rec.cz as f32 * BUILD_CELL_M,
    );
    // Off the grid's planes, the slab the grid cannot name under it.
    let y = if on_plane {
        crate::collide::col_base_y(seed, haven, cols, rec.cx, rec.cz)
            + crate::build::level_y(rec.level)
    } else if let Some(y) = cols.hulls().posed_floor(rec.level, x, z) {
        y
    } else {
        return crate::movement::Body::at(seed, haven, x, z);
    };
    crate::movement::Body {
        qx: crate::movement::quant_xz(x),
        qy: crate::movement::quant_y(y),
        qz: crate::movement::quant_xz(z),
        qvy: 0,
        grounded: true,
    }
}

/// The highest workbench rung among `recs` standing within `radius_m`
/// (planar, to the cell centre) of the point, or 0 when none does — the one
/// scan behind the tiered station check ([`Deploys::bench_near`]) and the
/// client's tree panel, which must agree with it about when a bench is
/// still "here".
///
/// A free function over records rather than only a `Deploys` method
/// because the client keeps the same records in its own mirror
/// (`client-core`'s `DeploySet`) and asks the same question of them. A row
/// past the def table reads as no bench rather than an index panic: the
/// mirror can hold a record whose def has not dripped yet.
pub fn best_bench_in(recs: &[DeployRec], dc: &DeployContent, x: f32, z: f32, radius_m: f32) -> u8 {
    let top = bench_tier(ARCH_WORKBENCH3);
    let r2 = radius_m * radius_m;
    let mut best = 0u8;
    for d in recs {
        let tier = dc
            .defs
            .get(d.row as usize)
            .map_or(0, |def| bench_tier(def.arch));
        if tier <= best {
            continue;
        }
        let (ax, az) = d.xz();
        let (dx, dz) = (ax - x, az - z);
        if dx * dx + dz * dz <= r2 {
            best = tier;
            if best >= top {
                break;
            }
        }
    }
    best
}

/// Whether any record of `arch` sits within `radius_m` (planar) of the
/// point — the furnace's station check. A free function for
/// [`best_bench_in`]'s reason: the client asks it of its own mirror, so the
/// crafting page can say a recipe needs a furnace before the sim refuses
/// it. A row past the def table reads as not that archetype.
pub fn arch_in(
    recs: &[DeployRec],
    dc: &DeployContent,
    arch: u8,
    x: f32,
    z: f32,
    radius_m: f32,
) -> bool {
    let r2 = radius_m * radius_m;
    recs.iter().any(|d| {
        if dc.defs.get(d.row as usize).map(|def| def.arch) != Some(arch) {
            return false;
        }
        let (ax, az) = d.xz();
        let (dx, dz) = (ax - x, az - z);
        dx * dx + dz * dz <= r2
    })
}

/// The point `place_deploy` measures reach to, for every `loc`. `build.rs`
/// measures `repair` to `build::anchor` instead, which is this point for a
/// plane and half a cell off it for an edge; named so the test that
/// pins that relation can name both functions rather than re-deriving one of
/// them and gating its own arithmetic.
///
/// `pub` because the client's deploy ghost is the second caller
/// (`client/ui/place.rs::deploy_verdict`): its reach guess must measure to
/// the same point this verb refuses on, not to a copy of it.
pub fn cell_center(cx: u16, cz: u16) -> (f32, f32) {
    (
        cx as f32 * crate::build::BUILD_CELL_M + crate::build::BUILD_CELL_M * 0.5,
        cz as f32 * crate::build::BUILD_CELL_M + crate::build::BUILD_CELL_M * 0.5,
    )
}

pub(crate) fn player_xz(p: &Player) -> (f32, f32) {
    (
        p.body.qx as f32 * crate::movement::POS_XZ_Q,
        p.body.qz as f32 * crate::movement::POS_XZ_Q,
    )
}

/// Whether `loc` is the kind of slot the placement class occupies.
///
/// `pub` because the client's deploy ghost is the second caller
/// (`client/ui/place.rs::deploy_verdict`): a preview that guessed this rule
/// instead of asking it would be the drift the quantize-both-sides law
/// exists to close.
///
/// A body class names **the plane** in a request (`LOC_PLANE`), and the
/// sim files the record under the first free slot of the cell
/// ([`BODY_LOCS`]): the player aimed at a spot, not at a slot number.
pub fn loc_fits_placement(placement: u8, loc: u8) -> bool {
    match placement {
        PLACE_DOORWAY | PLACE_WINDOW | PLACE_FRAME => is_edge_loc(loc),
        // A lock goes where its target lives: a door on a doorway's edge,
        // a box or a hearth in its body slot (locks on boxes, `DOORS.md`
        // §9.8). The support arm below still requires a lockable
        // deployable at the exact address, so this widening admits no
        // empty cell.
        PLACE_DOOR => (loc as usize) < 16,
        PLACE_GROUND | PLACE_FOUNDATION | PLACE_ANY => loc == LOC_PLANE,
        _ => false,
    }
}

/// The slots a cell's body deployables are filed under, in the order they
/// are handed out: every four-bit `loc` but the two straight edges, which a
/// door or a window in the cell's doorway owns, and `LOC_NONE`, an insert
/// in an edge the grid cannot name (freeform W4). Slot 0 is `LOC_PLANE`, so
/// the first deployable in a cell has exactly the address it had before
/// free placement. In the deploy store a `loc` is a name and nothing more —
/// slot 1 is not a riser and slot 4 is not a triangle.
pub const BODY_LOCS: [u8; 13] = [0, 1, 4, 5, 6, 7, 8, 9, 10, 11, 12, 14, 15];

/// Whether a deploy-store `loc` is a doorway edge — the door's, a window
/// insert's — rather than a body slot: a grid edge, or `LOC_NONE`, an edge
/// the grid cannot name, whose address then spells its id exactly as the
/// piece's does (`build::spell_id`, freeform W4).
#[inline]
pub fn is_edge_loc(loc: u8) -> bool {
    loc == LOC_EDGE_XLO || loc == LOC_EDGE_ZLO || loc == crate::build::LOC_NONE
}

/// Where an insert in an edge the grid cannot name hangs (freeform W4): the
/// edge's collision row, read off the index both ends keep — its middle
/// (world XZ), its floor, its run and its anticlockwise normal. `None` for
/// a grid address, or an edge the index does not hold.
pub fn posed_insert(cols: &ColIndex, cx: u16, cz: u16, level: u8, loc: u8) -> Option<InsertAt> {
    let id = crate::build::spelled_id(cx, cz, level, loc)?;
    let h = cols.hulls().find(crate::build::hull_key(id))?;
    let half = crate::build::BUILD_CELL_M * 0.5;
    Some(InsertAt {
        x: h.ox + h.ux * half,
        z: h.oz + h.uz * half,
        floor_y: h.floor_y,
        run: (h.ux, h.uz),
        normal: (h.vx, h.vz),
    })
}

/// [`posed_insert`]'s answer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InsertAt {
    pub x: f32,
    pub z: f32,
    pub floor_y: f32,
    pub run: (f32, f32),
    pub normal: (f32, f32),
}

/// An edge insert's middle: the grid's anchor, or a posed edge's.
pub fn edge_mid(cols: &ColIndex, cx: u16, cz: u16, level: u8, loc: u8) -> (f32, f32) {
    match posed_insert(cols, cx, cz, level, loc) {
        Some(at) => (at.x, at.z),
        None => crate::build::anchor(cx, cz, loc),
    }
}

impl DeployRec {
    /// Where it stands, world XZ: its cell's centre moved by its pose. An
    /// edge insert's pose is the centre, so this is the cell centre every
    /// door reach was always measured to.
    #[inline]
    pub fn xz(&self) -> (f32, f32) {
        crate::footprint::centre(self.cx, self.cz, self.pose)
    }

    /// Where it is for a claim, a reach or a bill: a door or an insert in
    /// an edge the grid cannot name at that edge's middle — its address
    /// spells the edge's id, not a cell (freeform W4) — and anything else
    /// where [`Self::xz`] has always put it.
    #[inline]
    pub fn place_xz(&self, cols: &ColIndex) -> (f32, f32) {
        if self.loc == crate::build::LOC_NONE {
            edge_mid(cols, self.cx, self.cz, self.level, self.loc)
        } else {
            self.xz()
        }
    }

    /// Where a hand reaches it: a door, a garage door or a shutter (an edge
    /// address) at its doorway's middle, where it hangs (`build::anchor`);
    /// anything else where it stands ([`Self::xz`]).
    #[inline]
    pub fn hand_xz(&self, cols: &ColIndex) -> (f32, f32) {
        if is_edge_loc(self.loc) {
            edge_mid(cols, self.cx, self.cz, self.level, self.loc)
        } else {
            self.xz()
        }
    }

    /// Its rectangle on the ground, if `arch` is a free-placed archetype.
    pub fn rect(&self, arch: u8) -> Option<Rect> {
        let (hw, hd) = crate::footprint::half_foot(arch)?;
        let (x, z) = self.xz();
        Some(Rect::new(x, z, hw, hd, self.pose.yaw))
    }
}

/// The point a structure verb measures to on a deployable — `build::anchor`
/// for an edge insert (its doorway's middle), the deployable's own centre
/// for anything placed freely. The deploy store's twin of `anchor`, which
/// reads a body slot's `loc` as a piece location and would answer a corner
/// the deployable is nowhere near.
pub fn rec_anchor(cols: &ColIndex, rec: &DeployRec) -> (f32, f32) {
    rec.hand_xz(cols)
}

/// The first body slot of `(cx, cz, level)` no record holds, or `None` when
/// the cell's slots are all taken. A container skips the one address whose
/// box handle would be the reserved 0 (`box_key`'s doc).
fn free_body_loc(deploys: &Deploys, cx: u16, cz: u16, level: u8, container: bool) -> Option<u8> {
    BODY_LOCS.iter().copied().find(|&loc| {
        deploys.find(cx, cz, level, loc).is_none()
            && !(container && box_key(cx, cz, level, loc) == 0)
    })
}

/// How far a blocking deployable's rectangle may fall away under it on
/// bare ground, metres, before the slope refuses it: it stands upright on
/// the lowest of its corners ([`ground_base`]), so this is how far its
/// uphill side may bed into the hill. A body walks over the ones that do
/// not block, and the renderer lays them along the slope instead; they may
/// fall away by [`WALKOVER_TILT`] of their own length — 1, the 45° a
/// foundation's own slope rule allows, so only a crease the centre's slope
/// cannot see refuses one.
pub const SOLID_TILT_M: f32 = 0.5;
pub const WALKOVER_TILT: f32 = 1.0;

/// Where a body deployable would stand, as [`body_site`] answers it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodySite {
    pub rect: Rect,
    /// True when it rests on bare ground rather than on a plane.
    pub ground: bool,
    /// The floor it stands on: the plane's surface, or [`ground_base`].
    pub base_y: f32,
}

/// The terrain a body deployable on bare ground rests at: the lowest ground
/// under its rectangle for one that stands [`upright`] (so the uphill side
/// beds in rather than the downhill side floating), the ground at its centre
/// for one a body walks over (drawn along the slope).
pub fn ground_base(seed: u64, haven: &terrain::Haven, rect: &Rect, upright: bool) -> f32 {
    if !upright {
        return terrain::ground(seed, haven, rect.x, rect.z);
    }
    let mut lo = f32::INFINITY;
    for (x, z) in rect.samples() {
        lo = lo.min(terrain::ground(seed, haven, x, z));
    }
    lo
}

/// The built floor under a deployable filed at `(cx, cz, level)` whose
/// centre is (x, z), or `None` when it stands on bare ground. A storey above
/// the ground is always a floor; at level 0 a plane under the centre says
/// so (placement never lets a ground deployable share a cell with a
/// foundation, and a plane's removal takes what stood on it).
///
/// The height is the column's floor (`build::column_floor_y` against its
/// stored plate) plus the storey — or, off the grid's planes, the floor of
/// the slab the grid cannot name under the centre (`Hulls::posed_floor`).
/// `collide::solid_bottom` is this function.
#[allow(clippy::too_many_arguments)]
pub fn built_floor(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    cx: u16,
    cz: u16,
    level: u8,
    x: f32,
    z: f32,
) -> Option<f32> {
    if !cols.get(cx, cz).plane_covers(
        level,
        x - cx as f32 * BUILD_CELL_M,
        z - cz as f32 * BUILD_CELL_M,
    ) {
        // A slab the grid cannot name — a triangle, a floor of a building
        // turned off the grid — carries its own floor (freeform W4).
        if let Some(y) = cols.hulls().posed_floor(level, x, z) {
            return Some(y);
        }
        if level == 0 {
            return None;
        }
    }
    Some(crate::collide::col_base_y(seed, haven, cols, cx, cz) + crate::build::level_y(level))
}

/// The floor a deployable stands on, read off what is under it now: its
/// built floor ([`built_floor`]; always, for an edge insert, which hangs in
/// its doorway on the column's floor) or the ground under its rectangle
/// ([`ground_base`]). The renderer stands the model here, the collision
/// walks stand the box here (`collide::solid_bottom`, the same rule with the
/// ground cached at indexing) and the interact pick aims at it.
pub fn body_base_y(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    rec: &DeployRec,
    arch: u8,
) -> f32 {
    if is_edge_loc(rec.loc) {
        if let Some(at) = posed_insert(cols, rec.cx, rec.cz, rec.level, rec.loc) {
            return at.floor_y;
        }
        return crate::collide::col_base_y(seed, haven, cols, rec.cx, rec.cz)
            + crate::build::level_y(rec.level);
    }
    let (x, z) = rec.xz();
    if let Some(y) = built_floor(seed, haven, cols, rec.cx, rec.cz, rec.level, x, z) {
        return y;
    }
    match rec.rect(arch) {
        Some(r) => ground_base(seed, haven, &r, upright(arch)),
        None => terrain::ground(seed, haven, x, z),
    }
}

/// [`body_base_y`] for the deployable box `b` belongs to: the box carries
/// its record's address and pose, which is all that reads. For a caller
/// that holds the box store mutably and cannot look the record up (the
/// farm's tank, `farm::step`).
pub fn box_base_y(seed: u64, haven: &terrain::Haven, cols: &ColIndex, b: &BoxRec, arch: u8) -> f32 {
    let rec = DeployRec {
        cx: b.cx,
        cz: b.cz,
        level: b.level,
        loc: b.loc,
        pose: b.pose,
        ..DeployRec::default()
    };
    body_base_y(seed, haven, cols, &rec, arch)
}

/// The collision index's row for a free-placed deployable, or `None` for an
/// edge insert. One a body walks over is filed too: it blocks nothing
/// (`SolidPose::volume`), but a blow stops on it. Its ground is computed
/// here, once, by the same function on the server and in the client's
/// predictor.
pub fn solid_pose(
    seed: u64,
    haven: &terrain::Haven,
    rec: &DeployRec,
    arch: u8,
) -> Option<SolidPose> {
    let rect = rec.rect(arch)?;
    Some(SolidPose {
        cx: rec.cx,
        cz: rec.cz,
        level: rec.level,
        loc: rec.loc,
        arch,
        pose: rec.pose,
        ground_y: ground_base(seed, haven, &rect, upright(arch)),
    })
}

/// Whether every support sample of `rect` stands on a plane at `level` at
/// exactly the floor height `floor` — the overhang rule: a deployable may
/// span two foundations of one plate, never hang off a base's edge or onto
/// a neighbour stepped a band higher or lower.
fn planes_carry(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    rect: &Rect,
    level: u8,
    floor: f32,
) -> bool {
    rect.samples().iter().all(|&(x, z)| {
        let (i, j) = (
            crate::build::build_cell_of(x),
            crate::build::build_cell_of(z),
        );
        if i < 0 || j < 0 || i >= MAX_BUILD_COORD as i32 || j >= MAX_BUILD_COORD as i32 {
            return false;
        }
        let (i, j) = (i as u16, j as u16);
        let m = cols.get(i, j);
        let grid = m.plane_covers(
            level,
            x - i as f32 * BUILD_CELL_M,
            z - j as f32 * BUILD_CELL_M,
        ) && crate::collide::col_base_y(seed, haven, cols, i, j)
            + crate::build::level_y(level)
            == floor;
        grid || cols.hulls().posed_floor(level, x, z) == Some(floor)
    })
}

/// Whether every sample of the rectangle is on a plane at `level` —
/// [`planes_carry`] without the heights, which is all a removal can change
/// (the floors that remain do not move). `gone` counts one piece that has
/// just left the index as still there, which is how the removal cascade
/// asks "was it carried": a grid piece by `(cx, cz, loc)`, a full plane or
/// a triangle half, or a slab the grid cannot name by the row it had.
fn planes_cover(cols: &ColIndex, rect: &Rect, level: u8, gone: Gone) -> bool {
    rect.samples().iter().all(|&(x, z)| {
        let (i, j) = (
            crate::build::build_cell_of(x),
            crate::build::build_cell_of(z),
        );
        if i < 0 || j < 0 || i >= MAX_BUILD_COORD as i32 || j >= MAX_BUILD_COORD as i32 {
            return false;
        }
        let (i, j) = (i as u16, j as u16);
        let (dx, dz) = (x - i as f32 * BUILD_CELL_M, z - j as f32 * BUILD_CELL_M);
        let was = match gone {
            Gone::Grid(gx, gz, loc) => {
                gx == i
                    && gz == j
                    && (loc == LOC_PLANE
                        || ((crate::build::LOC_TRI_XLO_ZLO..=crate::build::LOC_TRI_XHI_ZHI)
                            .contains(&loc)
                            && crate::collide::tri_half_has(loc, dx, dz)))
            }
            Gone::Posed(h) => h.level == level && h.slab_holds(x, z),
            Gone::Nothing => false,
        };
        was || cols.get(i, j).plane_covers(level, dx, dz)
            || cols.hulls().posed_floor(level, x, z).is_some()
    })
}

/// The piece [`planes_cover`] counts as still standing.
#[derive(Clone, Copy)]
enum Gone {
    Nothing,
    Grid(u16, u16, u8),
    Posed(crate::hull::Hull),
}

/// Whether a convex footprint (corners in order round it) and a rectangle
/// share area: the separating-axis test over both shapes' edge normals,
/// touching apart as [`Rect::overlaps`] reads it.
pub(crate) fn foot_overlaps(pts: &[(f32, f32)], r: &Rect) -> bool {
    let n = pts.len();
    let mut axes = [
        (r.c, -r.s),
        (r.s, r.c),
        (0.0, 0.0),
        (0.0, 0.0),
        (0.0, 0.0),
        (0.0, 0.0),
    ];
    for k in 0..n {
        let (ax, az) = pts[k];
        let (bx, bz) = pts[(k + 1) % n];
        let (ex, ez) = (bx - ax, bz - az);
        let len = (ex * ex + ez * ez).sqrt();
        if len > 1e-6 {
            axes[2 + k] = (-ez / len, ex / len);
        }
    }
    for &(nx, nz) in &axes[..2 + n] {
        if nx == 0.0 && nz == 0.0 {
            continue;
        }
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for &(x, z) in pts {
            let d = x * nx + z * nz;
            lo = lo.min(d);
            hi = hi.max(d);
        }
        let mid = r.x * nx + r.z * nz;
        let half = r.hw * crate::fmath::fabs(r.c * nx - r.s * nz)
            + r.hd * crate::fmath::fabs(r.s * nx + r.c * nz);
        if hi <= mid - half + crate::footprint::TOUCH_M
            || lo >= mid + half - crate::footprint::TOUCH_M
        {
            return false;
        }
    }
    true
}

/// Whether a row's footprint shares area with the rectangle — a flight on
/// a triangle, whose footprint its row cannot say, anywhere within a side
/// of its first corner.
fn hull_crosses(h: &crate::hull::Hull, rect: &Rect) -> bool {
    let (pts, n) = h.footprint();
    if n == 0 {
        return rect.dist2(h.ox, h.oz) < BUILD_CELL_M * BUILD_CELL_M;
    }
    foot_overlaps(&pts[..n], rect)
}

/// Every row the grid cannot name (freeform W4) filed near the rectangle,
/// until `f` answers true.
fn posed_near(cols: &ColIndex, rect: &Rect, mut f: impl FnMut(&crate::hull::Hull) -> bool) -> bool {
    let (ex, ez) = rect.half_aabb();
    let (ex, ez) = (ex + EDGE_HALF_M, ez + EDGE_HALF_M);
    cols.hulls()
        .near(rect.x - ex, rect.z - ez, rect.x + ex, rect.z + ez, |h| {
            h.hit.loc == crate::build::LOC_NONE && f(h)
        })
}

/// Half the thickness a wall, a doorway, a window or a frame occupies either
/// side of its edge line — what a deployable's rectangle must stay clear of.
const EDGE_HALF_M: f32 = crate::collide::WALL_THICKNESS_M * 0.5;

/// Whether any edge piece at `level` crosses the rectangle: the straight
/// edges of every cell around it (each a strip `EDGE_HALF_M` either side of
/// its boundary) and the diagonals through them. A doorway counts whole —
/// a box in a doorway is a box blocking it.
fn edges_cross(cols: &ColIndex, rect: &Rect, level: u8) -> bool {
    let (i0, j0, i1, j1) = crate::footprint::cells_under(rect, EDGE_HALF_M);
    let t = EDGE_HALF_M;
    let c = BUILD_CELL_M;
    // One past the far side, for the canonical low edges of the next cell.
    let i1 = (i1 as usize + 1).min(MAX_BUILD_COORD - 1) as u16;
    let j1 = (j1 as usize + 1).min(MAX_BUILD_COORD - 1) as u16;
    for i in i0..=i1 {
        for j in j0..=j1 {
            let m = cols.get(i, j);
            let (x0, z0) = (i as f32 * c, j as f32 * c);
            if m.edge_at(LOC_EDGE_XLO, level)
                && rect.overlaps(&Rect::aligned(x0 - t, z0 - t, x0 + t, z0 + c + t))
            {
                return true;
            }
            if m.edge_at(LOC_EDGE_ZLO, level)
                && rect.overlaps(&Rect::aligned(x0 - t, z0 - t, x0 + c + t, z0 + t))
            {
                return true;
            }
            // The diagonals run corner to corner through the centre: A
            // along (1, 1), B along (−1, 1), so a turned strip whose local
            // Z is that direction.
            let half = c * core::f32::consts::FRAC_1_SQRT_2;
            let r = core::f32::consts::FRAC_1_SQRT_2;
            let (mx, mz) = (x0 + c * 0.5, z0 + c * 0.5);
            if m.edge_at(LOC_DIAG_A, level)
                && rect.overlaps(&Rect {
                    x: mx,
                    z: mz,
                    hw: t,
                    hd: half,
                    s: r,
                    c: r,
                })
            {
                return true;
            }
            if m.edge_at(LOC_DIAG_B, level)
                && rect.overlaps(&Rect {
                    x: mx,
                    z: mz,
                    hw: t,
                    hd: half,
                    s: -r,
                    c: r,
                })
            {
                return true;
            }
        }
    }
    // And the edges the grid cannot name: a triangle's sides, the walls of
    // a building turned off the grid.
    posed_near(cols, rect, |h| {
        h.kind == crate::hull::HULL_EDGE && h.level == level && hull_crosses(h, rect)
    })
}

/// Whether the rectangle overlaps a cell holding a stair-class riser at
/// `level` — or, for a deployable on bare ground, any piece standing on the
/// ground in that cell (a foundation's flank, a triangle, the foundation
/// steps).
fn cell_bodies_cross(cols: &ColIndex, rect: &Rect, level: u8, ground: bool) -> bool {
    let (i0, j0, i1, j1) = crate::footprint::cells_under(rect, 0.0);
    for i in i0..=i1 {
        for j in j0..=j1 {
            let m = cols.get(i, j);
            let foundation = ground
                && (m.planes
                    | m.floor_frames
                    | m.tri_xlo_zlo
                    | m.tri_xhi_zlo
                    | m.tri_xlo_zhi
                    | m.tri_xhi_zhi)
                    & 1
                    != 0;
            if !(foundation || m.riser_at(level)) {
                continue;
            }
            let (x0, z0) = (i as f32 * BUILD_CELL_M, j as f32 * BUILD_CELL_M);
            if rect.overlaps(&Rect::aligned(x0, z0, x0 + BUILD_CELL_M, z0 + BUILD_CELL_M)) {
                return true;
            }
        }
    }
    // The bodies the grid cannot name, by their own footprints: a flight of
    // the storey, and on bare ground anything standing on the ground.
    posed_near(cols, rect, |h| {
        let foundation = ground && h.level == 0 && h.is_body();
        let riser = h.kind == crate::hull::HULL_RISER && h.level == level;
        (foundation || riser) && hull_crosses(h, rect)
    })
}

/// Whether two deployables may share floor: exactly one of them is a rug. A
/// rug is two centimetres of cloth a body walks over, so a box, a bed or a
/// bench stands on it; two rugs would draw through each other, and their
/// comfort is one rug's anyway (`World::furnish_comfort`).
fn layers(a: u8, b: u8) -> bool {
    (a == ARCH_RUG) != (b == ARCH_RUG)
}

/// Whether the rectangle of an `arch` deployable overlaps a placed body
/// deployable at `level`. A row the table does not know is not read as
/// anything: a client mirror can hold a record whose def has not dripped in,
/// and the server's table is whole.
///
/// A rug lies under everything else ([`layers`]): it crosses only another rug.
fn deploys_cross(recs: &[DeployRec], dc: &DeployContent, arch: u8, rect: &Rect, level: u8) -> bool {
    recs.iter().any(|d| {
        if d.level != level || is_edge_loc(d.loc) || d.row as u16 >= dc.def_count {
            return false;
        }
        if layers(arch, dc.defs[d.row as usize].arch) {
            return false;
        }
        let (x, z) = d.xz();
        let (dx, dz) = (x - rect.x, z - rect.z);
        let near = crate::footprint::FOOT_REACH_M * 2.0;
        if dx * dx + dz * dz > near * near {
            return false;
        }
        d.rect(dc.defs[d.row as usize].arch)
            .is_some_and(|r| r.overlaps(rect))
    })
}

/// Where a body deployable of `placement` and `arch` would stand at this
/// address and pose, or the refusal that stops it — the support and
/// clearance half of [`place_deploy`], pure over the stores the client's
/// mirror also holds (`cols`, the records, the def table), so the ghost
/// asks this same function rather than a copy of it.
///
/// - **Support.** A plane at `level` under the centre carries it when every
///   sample of its rectangle is on a plane of that storey at the same floor
///   height ([`planes_carry`]); else, at level 0 and for a class that takes
///   the ground, the terrain does when its centre would hold a foundation
///   and the ground under its rectangle falls away no more than the tilt
///   allows. Refusals: `REFUSE_D_SUPPORT`, or `REFUSE_D_TERRAIN` for a
///   ground-class deployable at level 0.
/// - **Clearance** (`REFUSE_D_SPOT`): no other body deployable's rectangle
///   (a rug and anything but a rug share floor), no edge piece of its
///   storey, no riser in a cell it covers, and — on bare ground — no
///   foundation's cell.
#[allow(clippy::too_many_arguments)]
pub fn body_site(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    recs: &[DeployRec],
    dc: &DeployContent,
    placement: u8,
    arch: u8,
    cx: u16,
    cz: u16,
    level: u8,
    pose: Pose,
) -> Result<BodySite, u32> {
    let probe = DeployRec {
        cx,
        cz,
        level,
        pose,
        ..DeployRec::default()
    };
    let Some(rect) = probe.rect(arch) else {
        return Err(REFUSE_D_SPOT);
    };
    let m = cols.get(cx, cz);
    let on_grid = m.plane_covers(
        level,
        rect.x - cx as f32 * BUILD_CELL_M,
        rect.z - cz as f32 * BUILD_CELL_M,
    );
    // Off the grid's planes, a slab the grid cannot name may be under it.
    let posed = if on_grid {
        None
    } else {
        cols.hulls().posed_floor(level, rect.x, rect.z)
    };
    let on_plane = on_grid || posed.is_some();
    let upright = upright(arch);
    let site = if on_plane && placement != PLACE_GROUND {
        let floor = posed.unwrap_or_else(|| {
            crate::collide::col_base_y(seed, haven, cols, cx, cz) + crate::build::level_y(level)
        });
        if !planes_carry(seed, haven, cols, &rect, level, floor) {
            return Err(REFUSE_D_SUPPORT);
        }
        BodySite {
            rect,
            ground: false,
            base_y: floor,
        }
    } else if level == 0 && !on_plane && matches!(placement, PLACE_GROUND | PLACE_ANY) {
        if !crate::build::deploy_terrain_ok(seed, haven, rect.x, rect.z) {
            return Err(REFUSE_D_TERRAIN);
        }
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for (x, z) in rect.samples() {
            let h = terrain::ground(seed, haven, x, z);
            lo = lo.min(h);
            hi = hi.max(h);
        }
        let tilt = if upright {
            SOLID_TILT_M
        } else {
            WALKOVER_TILT * (rect.hw.max(rect.hd) * 2.0)
        };
        if hi - lo > tilt {
            return Err(REFUSE_D_TERRAIN);
        }
        BodySite {
            rect,
            ground: true,
            base_y: ground_base(seed, haven, &rect, upright),
        }
    } else if placement == PLACE_GROUND && level == 0 {
        return Err(REFUSE_D_TERRAIN);
    } else {
        return Err(REFUSE_D_SUPPORT);
    };
    if deploys_cross(recs, dc, arch, &rect, level)
        || edges_cross(cols, &rect, level)
        || cell_bodies_cross(cols, &rect, level, site.ground)
    {
        return Err(REFUSE_D_SPOT);
    }
    Ok(site)
}

/// Whether placing a piece of `shape` at this address would cut through a
/// body deployable: a foundation over one standing on the ground, an edge
/// piece through one on its storey, a riser through one in its cell. The
/// build verb's half of free placement — `world.rs` asks it before
/// `build::place` (the build verb does not hold the deploy table), and the
/// client's build ghost asks it of its mirror.
#[allow(clippy::too_many_arguments)]
pub fn piece_crosses_deploys(
    cols: &ColIndex,
    recs: &[DeployRec],
    dc: &DeployContent,
    shape: u8,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
) -> bool {
    use crate::build::{
        SHAPE_FOUNDATION, SHAPE_FOUNDATION_STEPS, SHAPE_HALF_WALL, SHAPE_LOW_WALL,
        SHAPE_TRI_FOUNDATION, SHAPE_WALL,
    };
    let c = BUILD_CELL_M;
    let t = EDGE_HALF_M;
    let (x0, z0) = (cx as f32 * c, cz as f32 * c);
    let r = core::f32::consts::FRAC_1_SQRT_2;
    let (mx, mz) = (x0 + c * 0.5, z0 + c * 0.5);
    // The piece's own rectangle, and which deployables it can meet: an edge
    // piece meets its own storey's, a ground piece meets the ground's.
    let (piece, ground_only) = match (shape, loc) {
        (SHAPE_FOUNDATION | SHAPE_TRI_FOUNDATION | SHAPE_FOUNDATION_STEPS, _) => {
            (Rect::aligned(x0, z0, x0 + c, z0 + c), true)
        }
        (s, _) if crate::circulation::is_riser(s) => (Rect::aligned(x0, z0, x0 + c, z0 + c), false),
        (_, LOC_EDGE_XLO) => (Rect::aligned(x0 - t, z0 - t, x0 + t, z0 + c + t), false),
        (_, LOC_EDGE_ZLO) => (Rect::aligned(x0 - t, z0 - t, x0 + c + t, z0 + t), false),
        (SHAPE_WALL | SHAPE_HALF_WALL | SHAPE_LOW_WALL, LOC_DIAG_A) => (
            Rect {
                x: mx,
                z: mz,
                hw: t,
                hd: c * r,
                s: r,
                c: r,
            },
            false,
        ),
        (SHAPE_WALL | SHAPE_HALF_WALL | SHAPE_LOW_WALL, LOC_DIAG_B) => (
            Rect {
                x: mx,
                z: mz,
                hw: t,
                hd: c * r,
                s: -r,
                c: r,
            },
            false,
        ),
        // Floors and roofs land above whatever stands under them.
        _ => return false,
    };
    recs.iter().any(|d| {
        if d.level != level || is_edge_loc(d.loc) || d.row as u16 >= dc.def_count {
            return false;
        }
        let arch = dc.defs[d.row as usize].arch;
        if ground_only {
            // Only what stands on bare ground: a deployable on a plane at
            // level 0 is already on a foundation, and the new one goes
            // beside it.
            let (x, z) = d.xz();
            let on_plane =
                cols.get(d.cx, d.cz)
                    .plane_covers(0, x - d.cx as f32 * c, z - d.cz as f32 * c);
            if on_plane {
                return false;
            }
        }
        d.rect(arch).is_some_and(|rr| rr.overlaps(&piece))
    })
}

/// [`piece_crosses_deploys`] for a lattice site (`build::lattice_site`,
/// `build::free_site`): a site the grid names asks it by its grid address;
/// one the grid cannot name — a triangle, a building turned off the grid —
/// by the footprint its row would have.
pub fn site_crosses_deploys(
    pieces: &Pieces,
    recs: &[DeployRec],
    dc: &DeployContent,
    shape: u8,
    site: &crate::build::Site,
) -> bool {
    let level = site.addr.level;
    if let Some((cx, cz, loc)) = site.grid {
        return piece_crosses_deploys(pieces.cols(), recs, dc, shape, cx, cz, level, loc);
    }
    let Some(frame) = site.frame(pieces) else {
        return false;
    };
    let hit = crate::collide::PieceHit {
        cx: 0,
        cz: 0,
        level,
        loc: crate::build::LOC_NONE,
    };
    let h = crate::hull::posed_hull(1, hit, frame, &site.addr, shape);
    // A foundation meets what stands on bare ground, a flight or an edge
    // what stands on its storey; floors and roofs land above it all.
    let ground_only = crate::support::grounded(shape);
    if !(ground_only || h.kind == crate::hull::HULL_RISER || h.kind == crate::hull::HULL_EDGE) {
        return false;
    }
    let cols = pieces.cols();
    recs.iter().any(|d| {
        if d.level != level || is_edge_loc(d.loc) || d.row as u16 >= dc.def_count {
            return false;
        }
        let Some(r) = d.rect(dc.defs[d.row as usize].arch) else {
            return false;
        };
        if ground_only {
            // Only what stands on bare ground, as the grid's rule reads it.
            let (x, z) = d.xz();
            let c = BUILD_CELL_M;
            if cols
                .get(d.cx, d.cz)
                .plane_covers(0, x - d.cx as f32 * c, z - d.cz as f32 * c)
                || cols.hulls().posed_floor(0, x, z).is_some()
            {
                return false;
            }
        }
        hull_crosses(&h, &r)
    })
}

/// The owner of a deployable no player placed: the town's public stations.
/// Player ids are `(generation << 10) | slot` with generation ≥ 1, so 0 is
/// never a player. It cannot be picked up, damaged or taxed by upkeep.
pub const WORLD_OWNER: u32 = 0;

/// Stand an authored deployable of archetype `arch` at a ground cell, owned
/// by [`WORLD_OWNER`] — `place_deploy`'s stand-up without a player, a cost or
/// its placement rules (the town's floor is reserved from players, which is
/// the point). Idempotent: an address already holding a record is left
/// alone. Returns whether a record now stands there.
#[allow(clippy::too_many_arguments)]
pub fn stand_authored(
    seed: u64,
    haven: &terrain::Haven,
    dc: &DeployContent,
    pieces: &mut Pieces,
    deploys: &mut Deploys,
    arch: u8,
    cx: u16,
    cz: u16,
    tick: u64,
) -> bool {
    if deploys.find(cx, cz, 0, LOC_PLANE).is_some() {
        return true;
    }
    let Some(row) = dc.defs[..dc.def_count as usize]
        .iter()
        .position(|d| d.arch == arch)
    else {
        return false;
    };
    let def = dc.defs[row];
    if holds_items(arch) && deploys.boxes.len == MAX_BOXES {
        return false;
    }
    let rec = DeployRec {
        cx,
        cz,
        level: 0,
        loc: LOC_PLANE,
        pose: Pose::CENTRE,
        row: row as u8,
        owner: WORLD_OWNER,
        hp: def.hp,
        uh: (tick / UPKEEP_PERIOD_TICKS) as u16,
        open: false,
        has_lock: false,
        locked: false,
        dmg: 0,
        keyed: false,
        skin: 0,
    };
    if !deploys.insert(rec, tick) {
        return false;
    }
    if let Some(solid) = solid_pose(seed, haven, &rec, arch) {
        pieces.add_solid(solid);
    }
    if holds_items(arch) {
        let n = deploys.boxes.len;
        deploys.boxes.entries[n] = BoxRec {
            cx,
            cz,
            level: 0,
            loc: LOC_PLANE,
            pose: Pose::CENTRE,
            owner: WORLD_OWNER,
            items: [ItemStack::default(); BOX_SLOTS],
        };
        deploys.boxes.ovens[n] = crate::oven::OvenState {
            arch,
            ..Default::default()
        };
        deploys.boxes.len += 1;
    }
    true
}

/// Apply one deploy-place request (`Command::PlaceDeploy`). Refusals are
/// events, not errors. The deployable's own item is the cost, consumed
/// whole; EV_DEPLOY_PLACED announces the record for the wire.
///
/// **A body deployable is placed freely** (free placement): `pose` says
/// where in the cell its centre goes and which way it faces, the request
/// names the cell's plane, and the record is filed under the cell's first
/// free slot. Whether the spot holds it is [`body_site`] — the client's
/// ghost asks the same function. An edge insert or a lock keeps the grid
/// address it is aimed at and the centre pose.
#[allow(clippy::too_many_arguments)]
pub fn place_deploy(
    seed: u64,
    haven: &terrain::Haven,
    dc: &DeployContent,
    bc: &BuildContent,
    pieces: &mut Pieces,
    deploys: &mut Deploys,
    p: &mut Player,
    tick: u64,
    row: u16,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    pose: Pose,
    events: &mut EventQueue,
) {
    if crate::movement::swimming(&p.body) {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_SWIMMING, 0);
        return;
    }
    if row >= dc.def_count {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_KIND, 0);
        return;
    }
    let def = &dc.defs[row as usize];
    if def.hp == 0 {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_KIND, 0);
        return;
    }
    let body = matches!(def.placement, PLACE_GROUND | PLACE_FOUNDATION | PLACE_ANY);
    if (cx as usize) >= MAX_BUILD_COORD
        || (cz as usize) >= MAX_BUILD_COORD
        || (level as usize) >= MAX_BUILD_SOCKETS
        || !loc_fits_placement(def.placement, loc)
        // Only a body deployable stands anywhere; an insert and a lock go
        // exactly where their target is.
        || (!body && pose != Pose::CENTRE)
        // Every class but the lock wants the address **empty**; the lock
        // wants it occupied, and by a door (its `supported` arm below says
        // so). A body deployable takes a free slot rather than the plane.
        || (!body && def.placement != PLACE_DOOR && deploys.find(cx, cz, level, loc).is_some())
    {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_SPOT, 0);
        return;
    }
    // The slot a body deployable is filed under. A container skips the one
    // address whose handle is the reserved 0 (`box_key`'s doc: a box there
    // could be opened by nobody), which costs nothing but a slot number.
    let loc = if body {
        match free_body_loc(deploys, cx, cz, level, holds_items(def.arch)) {
            Some(l) => l,
            None => {
                events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_SPOT, 0);
                return;
            }
        }
    } else {
        loc
    };
    // A lock bolts onto what already stands there: a box or a hearth placed
    // freely is measured where it stands, a door's edge at the cell centre
    // it always was.
    let (ax, az) = match deploys.find(cx, cz, level, loc) {
        Some(host) if def.placement == PLACE_DOOR && !is_edge_loc(loc) => host.xz(),
        // An insert in an edge the grid cannot name is reached at that
        // edge's middle; a grid insert at its cell's centre, as ever.
        _ if loc == crate::build::LOC_NONE => edge_mid(pieces.cols(), cx, cz, level, loc),
        _ => crate::footprint::centre(cx, cz, pose),
    };
    if crate::terrain::build_reserved(haven, ax, az, crate::build::BUILD_CELL_M * 1.5) {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_SPOT, 0);
        return;
    }
    let (px, pz) = player_xz(p);
    let (dx, dz) = (ax - px, az - pz);
    if dx * dx + dz * dz > crate::build::BUILD_REACH_M * crate::build::BUILD_REACH_M {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_REACH, 0);
        return;
    }
    // A ladder goes up in anyone's claim: getting into a base is its job.
    if def.arch != ARCH_LADDER && crate::claim::foreign_claim(pieces, deploys, ax, az, p.id) {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_CLAIM, 0);
        return;
    }
    if body {
        if let Err(why) = body_site(
            seed,
            haven,
            pieces.cols(),
            deploys.entries(),
            dc,
            def.placement,
            def.arch,
            cx,
            cz,
            level,
            pose,
        ) {
            events.push(EV_DEPLOY_REFUSED, p.id, why, 0);
            return;
        }
    } else {
        let supported = match def.placement {
            PLACE_DOORWAY | PLACE_WINDOW | PLACE_FRAME => {
                pieces.find(cx, cz, level, loc).is_some_and(|r| {
                    Some(bc.pieces[r.row as usize].shape) == socket_shape(def.placement)
                })
            }
            // A lock's support is the thing it bolts to — a door, a box or
            // a hearth (`lockable`; `DOORS.md` §9.8, hearth lock v0).
            // Anyone in reach may bolt one onto a target that has none —
            // including one somebody else built, which is the reference's
            // claim mechanic (`DOORS.md` §5: the lock is not only who opens
            // it, it is whose door this is). The claim check above keeps a
            // stranger's lock off a crewed hearth, since the hearth stands
            // inside its own claim.
            PLACE_DOOR => deploys
                .find(cx, cz, level, loc)
                .is_some_and(|r| lockable(dc.defs[r.row as usize].arch)),
            _ => false,
        };
        if !supported {
            events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_SUPPORT, 0);
            return;
        }
    }
    if def.arch == ARCH_LOCK {
        // The lock's whole placement, and it returns rather than falling
        // through: no `DeployRec` is minted, because a lock is not a
        // deployable — it is a record about one (`lock.rs`).
        if deploys.locks.find(cx, cz, level, loc).is_some() {
            events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_HAS_LOCK, 0);
            return;
        }
        if deploys.locks.len() == MAX_LOCKS {
            events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_FULL, 0);
            return;
        }
        if !lock::holds(&p.inv, def.item) {
            events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_COST, 0);
            return;
        }
        let rec = if def.item == dc.key_lock_item {
            LockRec::fresh_key(cx, cz, level, loc, p.id)
        } else {
            LockRec::fresh(cx, cz, level, loc, p.id)
        };
        deploys.locks.insert(rec);
        inv_take(&mut p.inv, def.item, 1);
        // Bolted on, not armed: a fresh lock has no code and lets
        // everyone through until `ACCESS_OP_SET_CODE` gives it one, which
        // is the reference's own sequence. The announcement carries the
        // new `has_lock` bit so the client can prompt for a code — for a
        // box exactly as for a door, since EV_DOOR is addressed and the
        // client's mirror updates whatever record stands there.
        let di = deploys
            .find_index(cx, cz, level, loc)
            .expect("the support check just found the lock's target");
        deploys.entries[di].has_lock = true;
        deploys.entries[di].locked = rec.locked;
        announce_door(deploys, di, p.id, events);
        return;
    }
    if def.arch == ARCH_HEARTH {
        // No hearth inside any claim, own included — and *claim* is the
        // base's volume rather than the old circle, so two hearths in one
        // building refuse each other however far apart they stand along
        // it. That is the reference's "one cupboard per building"
        // (`BUILDING.md` §2) falling out of the shape rather than needing
        // a building identity to enforce. It also keeps a hearth alone in
        // its cell and storey, which is what lets `HearthRec` be named by
        // the cell.
        if crate::claim::any_claim(pieces, deploys, ax, az)
            || deploys.hearths[..deploys.hearth_count]
                .iter()
                .any(|h| h.cx == cx && h.cz == cz && h.level == level)
        {
            events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_OVERLAP, 0);
            return;
        }
        if deploys.hearth_count == MAX_HEARTHS {
            events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_FULL, 0);
            return;
        }
        // And each hand holds only its share of that store.
        if deploys.entries[..deploys.len]
            .iter()
            .filter(|d| d.owner == p.id && dc.defs[d.row as usize].arch == ARCH_HEARTH)
            .count()
            >= MAX_HEARTHS_PER_OWNER
        {
            events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_OWN_CAP, 0);
            return;
        }
    }
    if def.arch == ARCH_BAG && deploys.own_bag_count(dc, p.id) >= BAG_CAP {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_BAG_CAP, 0);
        return;
    }
    // Checked before the insert for the same reason the hearth cap is: the
    // record below cannot be written into a full store, so the append that
    // follows the insert needs no second guard.
    if holds_items(def.arch) && deploys.boxes.len == MAX_BOXES {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_FULL, 0);
        return;
    }
    // Each hand's share of that store is capped too
    // (`MAX_BOXES_PER_OWNER`), or one player's cheap boxes kept every fire
    // and furnace on the shard from being placed.
    if holds_items(def.arch)
        && deploys.boxes.entries[..deploys.boxes.len]
            .iter()
            .filter(|b| b.owner == p.id)
            .count()
            >= MAX_BOXES_PER_OWNER
    {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_OWN_CAP, 0);
        return;
    }
    // The turret table is shard-wide (`MAX_TURRETS`), so one hand may hold
    // only its share of it.
    if def.arch == ARCH_TURRET
        && deploys.entries[..deploys.len]
            .iter()
            .filter(|d| d.owner == p.id && dc.defs[d.row as usize].arch == ARCH_TURRET)
            .count()
            >= MAX_TURRETS_PER_OWNER
    {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_OWN_CAP, 0);
        return;
    }
    // So is the power grid (`MAX_POWER_NODES`): one hand holds its share.
    if crate::power::is_part(def.arch)
        && deploys.entries[..deploys.len]
            .iter()
            .filter(|d| d.owner == p.id && crate::power::is_part(dc.defs[d.row as usize].arch))
            .count()
            >= MAX_POWER_NODES_PER_OWNER
    {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_OWN_CAP, 0);
        return;
    }
    // The catchers' own cap: each one's watering scan is bounded by it.
    if def.arch == ARCH_CATCHER
        && deploys
            .oven_states()
            .iter()
            .filter(|o| o.arch == ARCH_CATCHER)
            .count()
            >= crate::limits::MAX_CATCHERS
    {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_FULL, 0);
        return;
    }
    if inv_count(&p.inv, def.item) < 1 {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_COST, 0);
        return;
    }
    // The stack in hand is the one placed, so a skinned door in hand is the
    // door that stands. Bots place with nothing selected: the first stack.
    let sel = p.frame.sel as usize;
    let slot = if p
        .inv
        .get(sel)
        .is_some_and(|s| s.count > 0 && s.item == def.item)
    {
        sel
    } else {
        p.inv
            .iter()
            .position(|s| s.count > 0 && s.item == def.item)
            .unwrap_or(0)
    };
    let rec = DeployRec {
        cx,
        cz,
        level,
        loc,
        pose,
        row: row as u8,
        owner: p.id,
        hp: def.hp,
        uh: (tick / UPKEEP_PERIOD_TICKS) as u16,
        open: false,
        // A door is born **bare** (lock v1). lock v0 had it born locked to
        // its placer, which made the door free and the security free; the
        // security is what costs now, and a door nobody has bolted a lock
        // onto is a door anyone in reach may work (`DOORS.md` §9.2).
        has_lock: false,
        locked: false,
        // Wire-only; the store never maintains it (`PieceRec::dmg`).
        dmg: 0,
        keyed: false,
        skin: p.inv[slot].skin,
    };
    if !deploys.insert(rec, tick) {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_FULL, 0);
        return;
    }
    if edge_insert(def.arch) {
        // Doors place closed and seal their doorway (door v0).
        pieces.set_insert(cx, cz, level, loc, def.arch, true);
    }
    // A body deploy with a volume becomes movement collision the moment it
    // stands — the same lockstep the shut bit above keeps, one line down
    // (deploy collision v0). Nothing checks whether a player is standing
    // in the new volume, deliberately: the veto-lift in `movement::step`
    // already makes being inside non-absorbing, exactly as a node
    // respawning around a body does.
    if let Some(solid) = solid_pose(seed, haven, &rec, def.arch) {
        pieces.add_solid(solid);
    }
    if def.arch == ARCH_HEARTH {
        deploys.hearths[deploys.hearth_count] = HearthRec {
            cx,
            cz,
            level,
            loc,
            owner: p.id,
            stock: [0; HEARTH_STOCK_ROWS],
            // Placing it joins its crew — the reference's own rule
            // (`BUILDING.md` §1 fact 4), and the reason there is no
            // separate "authorize yourself at your own hearth" step.
            crew: CrewList::of(p.id),
        };
        deploys.hearth_count += 1;
        deploys.hearth_gen += 1;
    }
    // A box, a fire and a furnace are one store: an oven's contents are a
    // box's contents, which is what lets `CONT_BOX` address a campfire
    // and the open/move/sync verbs work on one without a wire field
    // invented for a second kind of container (`oven.rs`).
    if holds_items(def.arch) {
        let n = deploys.boxes.len;
        deploys.boxes.entries[n] = BoxRec {
            cx,
            cz,
            level,
            loc,
            pose,
            owner: p.id,
            items: [ItemStack::default(); BOX_SLOTS],
        };
        deploys.boxes.ovens[n] = crate::oven::OvenState {
            arch: def.arch,
            ..Default::default()
        };
        deploys.boxes.len += 1;
    }
    let held = &mut p.inv[slot];
    held.count -= 1;
    if held.count == 0 {
        *held = ItemStack::default();
    }
    events.push(
        EV_DEPLOY_PLACED,
        crate::gather::cell_key(cx, cz),
        ((level as u32) << 16) | ((loc as u32) << 8) | row as u32,
        p.id,
    );
}

/// Apply one feed request (`Command::Feed`): move up to `FEED_CHUNK`
/// units per upkeep material from the feeder into the hearth at the
/// address, capped at `STOCK_MAX` per row. Any hearth in reach accepts
/// (a gift is not a grief); EV_STOCK acks the feeder with the address —
/// the wire reads the new stock from the world when it encodes.
pub fn feed(
    dc: &DeployContent,
    deploys: &mut Deploys,
    p: &mut Player,
    cx: u16,
    cz: u16,
    level: u8,
    events: &mut EventQueue,
) {
    let Some(h) = deploys.hearths[..deploys.hearth_count]
        .iter()
        .position(|h| h.cx == cx && h.cz == cz && h.level == level)
    else {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_HEARTH, 0);
        return;
    };
    let (ax, az) = deploys.hearth_xz(&deploys.hearths[h]);
    let (px, pz) = player_xz(p);
    let (dx, dz) = (ax - px, az - pz);
    if dx * dx + dz * dz > crate::build::BUILD_REACH_M * crate::build::BUILD_REACH_M {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_REACH, 0);
        return;
    }
    for m in 0..dc.mat_count as usize {
        let item = dc.mats[m];
        let room = STOCK_MAX.saturating_sub(deploys.hearths[h].stock[m]);
        let want = FEED_CHUNK.min(room).min(inv_count(&p.inv, item));
        if want > 0 {
            let took = inv_take(&mut p.inv, item, want);
            deploys.hearths[h].stock[m] += took;
        }
    }
    events.push(
        EV_STOCK,
        p.id,
        crate::gather::cell_key(cx, cz),
        level as u32,
    );
}

/// Take up to `FEED_CHUNK` of stock row `row` out of the hearth at the
/// address (`Command::TakeStock`) — what fits in the pack, and no more.
/// **Crew only**: feeding is a gift anyone may give, taking is the crew's,
/// and the refusal is the lock's own sentence (`REFUSE_D_OWNER`), the one
/// every other crew-gated act at a hearth gives. EV_STOCK acks it as it
/// acks a feed.
pub fn take_stock(
    dc: &DeployContent,
    gc: &crate::gather::GatherContent,
    deploys: &mut Deploys,
    p: &mut Player,
    (cx, cz, level): (u16, u16, u8),
    row: u8,
    events: &mut EventQueue,
) {
    let Some(h) = deploys.hearths[..deploys.hearth_count]
        .iter()
        .position(|h| h.cx == cx && h.cz == cz && h.level == level)
    else {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_HEARTH, 0);
        return;
    };
    let (ax, az) = deploys.hearth_xz(&deploys.hearths[h]);
    let (px, pz) = player_xz(p);
    let (dx, dz) = (ax - px, az - pz);
    if dx * dx + dz * dz > crate::build::BUILD_REACH_M * crate::build::BUILD_REACH_M {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_REACH, 0);
        return;
    }
    if !deploys.hearths[h].crew.contains(p.id) {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_OWNER, 0);
        return;
    }
    let m = row as usize;
    if m >= dc.mat_count as usize {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_KIND, 0);
        return;
    }
    let item = dc.mats[m];
    let want = FEED_CHUNK
        .min(deploys.hearths[h].stock[m])
        .min(u16::MAX as u32) as u16;
    let got = crate::gather::inv_add(
        &mut p.inv,
        item,
        want,
        gc.stack_max_of(item),
        gc.cond_max_of(item),
    );
    deploys.hearths[h].stock[m] -= got as u32;
    events.push(
        EV_STOCK,
        p.id,
        crate::gather::cell_key(cx, cz),
        level as u32,
    );
}

/// The verb's target at the address, if one of an `accept`ed archetype is
/// there and the player stands within build reach of its cell center.
/// Both refusals are pushed here, so the use and lock paths bounce
/// identically for the same reason. `accept` is `arch_is_door` for the
/// use verb (only a door has a leaf to toggle) and `lockable` for the
/// lock verb (a box carries the same lock — `DOORS.md` §9.8).
#[allow(clippy::too_many_arguments)]
fn door_in_reach(
    dc: &DeployContent,
    cols: &ColIndex,
    deploys: &Deploys,
    p: &Player,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    accept: fn(u8) -> bool,
    events: &mut EventQueue,
) -> Option<usize> {
    let hit = deploys.entries[..deploys.len]
        .iter()
        .position(|d| d.cx == cx && d.cz == cz && d.level == level && d.loc == loc)
        .filter(|&i| accept(dc.defs[deploys.entries[i].row as usize].arch));
    let Some(i) = hit else {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_DOOR, 0);
        return None;
    };
    // A door is measured to where it hangs, not to its cell's centre 1.5 m
    // behind it; a locked box to where it stands. The storey and the line
    // are `reach.rs`'s, asked by `World`, which holds the collision index.
    let rec = &deploys.entries[i];
    let (ax, az) = rec.hand_xz(cols);
    let reach = if is_edge_loc(rec.loc) {
        crate::backpack::LOOT_REACH_M
    } else {
        STATION_REACH_M
    };
    let (px, pz) = player_xz(p);
    let (dx, dz) = (ax - px, az - pz);
    if dx * dx + dz * dz > reach * reach {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_REACH, 0);
        return None;
    }
    Some(i)
}

/// EV_DOOR: the deployable's whole leaf-and-lock state after a change,
/// absolute (world.rs documents the packing). One announcement serves the
/// toggle and the lock, so a client never holds half a door — and it
/// serves a **box's** lock bits too (locks on boxes): the event is
/// addressed, the client's mirror updates whatever record stands there,
/// and a box's `open` is simply always false.
pub(crate) fn announce_door(deploys: &Deploys, i: usize, by: u32, events: &mut EventQueue) {
    let d = &deploys.entries[i];
    events.push(
        EV_DOOR,
        crate::gather::cell_key(d.cx, d.cz),
        ((d.level as u32) << 16)
            | ((d.loc as u32) << 8)
            | ((d.has_lock as u32) << 2)
            | ((d.locked as u32) << 1)
            | d.open as u32,
        by,
    );
}

/// Apply one use request (`Command::Use`): toggle the door at the
/// address. Any player within build reach may toggle a door the lock at
/// that address lets them through — which is **every** door with no lock
/// on it, and every door whose lock is unlocked (lock v1). A refusal
/// **knocks**: the shut bit does not move, the sender gets
/// `REFUSE_D_OWNER`, and everyone gets `EV_KNOCK`.
///
/// One predicate, asked once, for open and for close alike — the
/// reference asks its lock on `OnTryToOpen` *and* `OnTryToClose`
/// (`reference/DOORS.md` §1 fact 3) and a toggle gets that for free. It
/// must keep getting it for free: a fast path that skipped the check when
/// closing would let a stranger shut you in.
///
/// The tier is the **door tier** ([`Deploys::lock_passes`] →
/// `Locks::passes`): any grant swings the leaf, which is a GUEST code's
/// whole verb (`DOORS.md` §2.2) — deliberately one tier softer than
/// `pick_up`'s `Locks::passes_full`. The guest press in
/// `a_guest_works_a_locked_door_and_cannot_pocket_it` goes red if the
/// two tiers are ever conflated again.
///
/// The shut bit in the collision index flips in the same call, so the
/// tick that toggles is the tick that blocks (or opens); EV_DOOR
/// announces the new state for the wire.
///
/// Returns **whose leaf this was** when one actually moved — the trust
/// ledger's counterparty (`world.rs`'s `EV_TRUST`). Deliberately the
/// deployable's owner and not the lock's: the thing worked is the door,
/// and a lock is a separate entity that another hand may have bolted on
/// (`reference/DOORS.md` §1). `None` for every refusal, so the row is a
/// record of access *exercised* and never of access asked for — the knock
/// is already the event for that.
#[allow(clippy::too_many_arguments)]
pub fn use_door(
    dc: &DeployContent,
    pieces: &mut Pieces,
    deploys: &mut Deploys,
    p: &mut Player,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    events: &mut EventQueue,
) -> Option<u32> {
    let i = door_in_reach(
        dc,
        pieces.cols(),
        deploys,
        p,
        cx,
        cz,
        level,
        loc,
        arch_is_door,
        events,
    )?;
    if !deploys.lock_passes(cx, cz, level, loc, p.id)
        && !key_crew_passes(pieces, deploys, cx, cz, level, loc, p.id)
    {
        // Knocking is the whole reason a refusal here is not silent
        // (`DOORS.md` §4): it is the only channel a locked-out player has
        // to the person inside, and it costs one broadcast. Both go out —
        // the sender still learns *why* nothing swung.
        events.push(
            EV_KNOCK,
            crate::gather::cell_key(cx, cz),
            ((level as u32) << 16) | ((loc as u32) << 8),
            p.id,
        );
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_OWNER, 0);
        return None;
    }
    let open = !deploys.entries[i].open;
    deploys.entries[i].open = open;
    pieces.set_insert(
        cx,
        cz,
        level,
        loc,
        dc.defs[deploys.entries[i].row as usize].arch,
        !open,
    );
    announce_door(deploys, i, p.id, events);
    Some(deploys.entries[i].owner)
}

/// A key lock also opens for its owner's hearth crew: anyone on every crew
/// the lock's owner is on, of the hearths whose claim covers the door
/// (`claim::shares_crew`; `crew_op` on leave and clear). Rust shares a key
/// lock by crafting keys; the crew is ours. Not "on every crew here": a
/// raider's own hearth on a foundation beside a hearthless base claims its
/// doors too, and that rule let the raider through every key lock in it.
fn key_crew_passes(
    pieces: &Pieces,
    deploys: &Deploys,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    id: u32,
) -> bool {
    let Some(owner) = deploys
        .locks
        .find(cx, cz, level, loc)
        .filter(|l| l.is_key())
        .map(|l| l.owner)
    else {
        return false;
    };
    let Some(d) = deploys.find(cx, cz, level, loc) else {
        return false;
    };
    let (x, z) = d.place_xz(pieces.cols());
    crate::claim::shares_crew(pieces, deploys, x, z, owner, id)
}

/// Apply one lock request (`Command::Access`): run `op` against the code
/// lock at the address (lock v1, `lock.rs` owns the rules).
///
/// Absolute rather than a toggle, for lock v0's reason: two presses
/// racing must agree on the result, not swap it. The leaf never moves —
/// locking an open door leaves it open, and whoever the lock remembers is
/// then the one who can shut it.
///
/// This function is the **seam**, and it is deliberately the only one:
/// `lock.rs` decides, `deploy.rs` spends the item, mirrors the bit onto
/// `DeployRec` and pushes the events. Neither half writes the other's
/// state, so the reason code and the announcement shape exist in exactly
/// one place each.
#[allow(clippy::too_many_arguments)]
pub fn lock_op(
    dc: &DeployContent,
    gc: &GatherContent,
    cols: &ColIndex,
    deploys: &mut Deploys,
    p: &mut Player,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    op: u8,
    code: u16,
    tick: u64,
    events: &mut EventQueue,
    spill: &mut [ItemStack; INV_SLOTS],
) -> Option<u32> {
    let di = door_in_reach(dc, cols, deploys, p, cx, cz, level, loc, lockable, events)?;
    let Some(li) = deploys.locks.find_index(cx, cz, level, loc) else {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_NO_LOCK, 0);
        return None;
    };
    // Read before the op, because the op can take the lock off the door
    // (`Outcome::Removed`) and the owner would then be a field of a record
    // that no longer stands.
    let owner = deploys.locks.entries[li].owner;
    let keyed = deploys.locks.entries[li].is_key();
    match lock::apply(&mut deploys.locks, li, p.id, op, code, tick) {
        Outcome::Done { relock } => {
            deploys.entries[di].locked = relock;
            announce_door(deploys, di, p.id, events);
        }
        Outcome::Removed => {
            // The lock item comes back to the hand that unbolted it, and
            // the door is anyone's again (`DOORS.md` §7 verb 8). A full
            // inventory used to lose it, and this comment used to argue
            // that was correct because every other give here did the same
            // — which stopped being true the moment the other gives took
            // the spill. It falls at the unbolter's feet now, so a player
            // carrying a full load can still take a lock off *and* keep it.
            if let Some(item) = lock_item(dc, keyed) {
                lock::give_back(
                    &mut p.inv,
                    spill,
                    item,
                    gc.stack_max_of(item),
                    gc.cond_max_of(item),
                );
            }
            deploys.entries[di].has_lock = false;
            deploys.entries[di].locked = false;
            announce_door(deploys, di, p.id, events);
        }
        Outcome::Authorized { grant } => {
            // A full crew answers with the refusal alone: announcing the
            // grant first read on screen as "you're on the crew" a line
            // before "that lock remembers too many" took it back.
            let hearth_full = grant == lock::GRANT_FULL
                && dc.defs[deploys.entries[di].row as usize].arch == ARCH_HEARTH
                && deploys.hearths[..deploys.hearth_count]
                    .iter()
                    .find(|hr| hr.cx == cx && hr.cz == cz && hr.level == level)
                    .is_some_and(|hr| {
                        !hr.crew.contains(p.id) && hr.crew.members().len() >= HEARTH_CREW_CAP
                    });
            if !hearth_full {
                events.push(
                    EV_AUTH,
                    crate::gather::cell_key(cx, cz),
                    ((level as u32) << 16) | ((loc as u32) << 8) | grant as u32,
                    p.id,
                );
            }
            // **At a hearth, the right code is the whole invitation**
            // (hearth lock v0): the reference asks for two acts — open the
            // lock, then authorize — and ours folds them, because the
            // second can only ever succeed after the first
            // ([`hearth_admits`]) and a keypad that remembered you but left
            // you off the crew would be a press that did half of what it
            // said. One `EV_AUTH` carries both: the grant is the lock's,
            // and a full grant IS crew standing. A full crew refuses with
            // the lock's own reason; the lock still remembers the hand.
            if grant == lock::GRANT_FULL
                && dc.defs[deploys.entries[di].row as usize].arch == ARCH_HEARTH
            {
                if let Some(h) = deploys.hearths[..deploys.hearth_count]
                    .iter()
                    .position(|hr| hr.cx == cx && hr.cz == cz && hr.level == level)
                {
                    if deploys.hearths[h].crew.add(p.id) == Added::Full {
                        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_AUTH_FULL, 0);
                    }
                }
            }
            // The one outcome here that is a *trust* act: a hand this lock
            // did not know now stands on its list, and the owner may or
            // may not have been there to see it (`world.rs`'s `EV_TRUST`).
            return Some(owner);
        }
        Outcome::Wrong { shock, shut } => {
            // The funnel, **unreduced**: the shock's whole job is to cost
            // tries, and an armored raider immune to it is a keypad with
            // no ladder. `lock::shock_amount` still owns the floor at 1 hp
            // — it is the door's rule, not the funnel's.
            let took = lock::shock_amount(p.hp, shock);
            crate::combat::hurt_unreduced(p, took);
            // Absolute, like every other health reading (`EV_HEALTH`'s own
            // doc): a client that misses this one hears the whole truth
            // from the next.
            events.push(EV_HEALTH, p.id, p.hp as u32, p.hp_max as u32);
            let reason = if shut {
                REFUSE_D_LOCKOUT
            } else {
                REFUSE_D_CODE
            };
            events.push(EV_DEPLOY_REFUSED, p.id, reason, 0);
        }
        Outcome::LockedOut => events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_LOCKOUT, 0),
        Outcome::Denied => events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_OWNER, 0),
        Outcome::ListFull => events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_AUTH_FULL, 0),
        Outcome::BadOp => events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_KIND, 0),
    }
    None
}

/// Whether `p`'s hand may lift the deployable at the address, before
/// anything about what is in it: one stands there, it is no world fixture,
/// it is within build reach, in no one else's claim (a ladder comes away
/// from anyone's), and its lock passes the hand. Its index, or the
/// `REFUSE_D_*` [`pick_up`] would say. Asked first by every pick-up, so an
/// empty-or-not rule never answers a hand that could not have lifted it
/// anyway.
#[allow(clippy::too_many_arguments)]
pub fn pick_up_hand(
    dc: &DeployContent,
    pieces: &Pieces,
    deploys: &Deploys,
    p: &Player,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
) -> Result<usize, u32> {
    let Some(i) = deploys.find_index(cx, cz, level, loc) else {
        return Err(REFUSE_D_SPOT);
    };
    if deploys.entries[i].owner == WORLD_OWNER {
        return Err(REFUSE_D_OWNER);
    }
    let (ax, az) = deploys.entries[i].place_xz(pieces.cols());
    let (px, pz) = player_xz(p);
    let (dx, dz) = (ax - px, az - pz);
    if dx * dx + dz * dz > crate::build::BUILD_REACH_M * crate::build::BUILD_REACH_M {
        return Err(REFUSE_D_REACH);
    }
    if dc.defs[deploys.entries[i].row as usize].arch != ARCH_LADDER
        && crate::claim::foreign_claim(pieces, deploys, ax, az, p.id)
    {
        return Err(REFUSE_D_CLAIM);
    }
    if !deploys.locks.passes_full(cx, cz, level, loc, p.id) {
        return Err(REFUSE_D_OWNER);
    }
    Ok(i)
}

/// Take a deployable back up and return its item — **pickup v1**
/// (`reference/BUILDING.md` §7 verb 11, and `DOORS.md` §7 verb 9, which
/// are the same verb seen from two documents).
///
/// **Deliberately not window-gated, where the piece verb is.** The
/// reference lets an authorized player pick a deployable up inside
/// privilege at any time and only time-boxes *building blocks*, and the
/// asymmetry is right: a box is furniture and a wall is a base. The
/// consequence worth stating is the one `DOORS.md` §5 already states —
/// on unclaimed ground **anyone in reach may take it**, which is what
/// makes a hearth worth placing. Except a vending machine, a turret and a
/// sleeping bag, which come up only for the hands they answer to.
///
/// A deployable with a lock on it is the one extra check: the lock is the
/// thing saying whose door — or whose box — this is, so a hand it does
/// not know cannot lift the thing out from under it. Without that, every
/// code lock in the game would be defeated by picking up what it is
/// bolted to. The tier is **full rights**, not any grant
/// (`Locks::passes_full`): a pickup pockets the lock, and taking the lock
/// off is on the guest tier's "nothing else" side (`DOORS.md` §2.2,
/// Devblog 149's list) — so a guest-code holder is refused here exactly
/// as `ACCESS_OP_TAKE` refuses them. An unlocked one stays anyone's,
/// which is demolish v1's landed rule.
///
/// `spill` catches both gives — the deployable and a lock that came up
/// with it — for a pack that has no room (`NOW.md` §0sp2, 2026-08-14). The
/// fall-point is the picker's feet and `build::demolish`'s doc has the
/// whole argument for why the deployable's own cell is not a rival answer:
/// this verb refuses beyond `BUILD_REACH_M` too, which is the merge radius.
#[allow(clippy::too_many_arguments)]
pub fn pick_up(
    dc: &DeployContent,
    gc: &GatherContent,
    pieces: &mut Pieces,
    deploys: &mut Deploys,
    p: &mut Player,
    tick: u64,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    events: &mut EventQueue,
    spill: &mut [ItemStack; INV_SLOTS],
) {
    let i = match pick_up_hand(dc, pieces, deploys, p, cx, cz, level, loc) {
        Ok(i) => i,
        Err(why) => {
            events.push(EV_DEPLOY_REFUSED, p.id, why, 0);
            return;
        }
    };
    let (ax, az) = deploys.entries[i].place_xz(pieces.cols());
    let rec = deploys.entries[i];
    let def = dc.defs[rec.row as usize];
    // A vending machine, a turret and a bag somebody wakes in come up only
    // for the hands they answer to (`turret::spares`: the owner, or the crew
    // of the claim it stands in): on open ground anyone may lift a box, but
    // a shop's stock is not anyone's, a gun is not disarmed by walking off
    // with it, and a stranger's respawn is not pocketed.
    if matches!(def.arch, ARCH_VENDING | ARCH_TURRET | ARCH_BAG)
        && !crate::turret::spares(pieces, deploys, rec.owner, ax, az, p.id)
    {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_OWNER, 0);
        return;
    }
    // A spent bag stays down until it is ready again, for every hand:
    // lifted and set back down it would be born ready (`Deploys::insert`),
    // and the cooldown would last one pickup — a friend's included, handed
    // back. Why is the owner's to hear; anyone else hears the lock's
    // sentence rather than that somebody just woke here.
    if def.arch == ARCH_BAG && deploys.bag_ready[i] > tick {
        let why = if rec.owner == p.id {
            REFUSE_D_BAG_SPENT
        } else {
            REFUSE_D_OWNER
        };
        events.push(EV_DEPLOY_REFUSED, p.id, why, 0);
        return;
    }
    // A container comes up empty or not at all.
    if (is_chest(def.arch) || def.arch == ARCH_VENDING)
        && deploys
            .box_index(box_key(cx, cz, level, loc))
            .is_some_and(|b| !deploys.boxes.entries[b].is_empty())
    {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_NOT_EMPTY, 0);
        return;
    }
    // ...and a hearth with stock in it would take the stock with it.
    if def.arch == ARCH_HEARTH
        && deploys.hearths[..deploys.hearth_count]
            .iter()
            .any(|h| h.cx == cx && h.cz == cz && h.level == level && h.stock.iter().any(|&s| s > 0))
    {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_NOT_EMPTY, 0);
        return;
    }
    // A door's lock comes up with it, as a second item: it is a separate
    // thing bolted on (`DOORS.md` §1 fact 1), so it is separately
    // returned rather than destroyed with the frame.
    if let Some(l) = deploys.locks.find(cx, cz, level, loc) {
        if let Some(item) = lock_item(dc, l.is_key()) {
            lock::give_back(
                &mut p.inv,
                spill,
                item,
                gc.stack_max_of(item),
                gc.cond_max_of(item),
            );
        }
    }
    // It comes back wearing the skin it was placed in.
    crate::gather::inv_add_spilling_skinned(
        &mut p.inv,
        spill,
        def.item,
        1,
        gc.stack_max_of(def.item),
        gc.cond_max_of(def.item),
        rec.skin,
    );
    drop_deploy(dc, pieces, deploys, i, events);
}

/// Whether `id` may join this hearth's crew — the one admission rule,
/// asked by the crew's own join and by a code entered at the hearth's lock
/// (hearth lock v0). A hearth takes its own members and **whoever its lock
/// remembers at full rights**; a bare hearth with nobody on its crew is
/// anyone's (a bare door's rule). The lock's list is the invitation: a
/// guest code opens nothing here, and a fresh lock remembers only the hand
/// that bolted it on, so bolting one on shares nothing until a code is set
/// and told. **An empty crew behind a lock is not an unclaimed thing** — the
/// last member leaving must not open a locked base to whoever walks up.
///
/// Evicting follows from the same sentence and is the reference's own
/// pair of acts: clearing the crew leaves the lock's list standing, so a
/// hand still on it can walk back in — setting a new code is what forgets
/// them (`lock.rs`'s `reset_lists`).
pub fn hearth_admits(locks: &Locks, h: &HearthRec, id: u32) -> bool {
    if h.crew.contains(id) {
        return true;
    }
    // The hearth's own slot: free placement can put a box in slot 0 of
    // the same cell, and that box's lock is not this hearth's.
    match locks.find(h.cx, h.cz, h.level, h.loc) {
        Some(l) => l.grant(id) == lock::GRANT_FULL,
        None => h.crew.is_empty(),
    }
}

/// Apply one crew op to the hearth at the address (hearth crew v1,
/// `reference/BUILDING.md` §9.1). `Command::Access` routes here when the
/// address holds a hearth and to `lock_op` when it holds a door — one
/// verb, because "who may do this here" is one question and the answer
/// lives in a `Roster` either way.
///
/// The reference's own three (`BUILDING.md` §2): press to add yourself,
/// press again to remove yourself, hold for clear. **Self-service is the
/// whole model** — you authorize *yourself* at a hearth whose crew let you
/// reach it, which is why there is no id on the wire and nothing to forge:
/// the only player a crew op can name is its sender.
///
/// Returns **whose hearth this was** when an op actually landed — the same
/// counterparty `use_door` returns and for the same ledger (`world.rs`'s
/// `EV_TRUST`). The op worth having it for is the clear: only a crew
/// member may run it and it evicts everyone else, so a crew member who
/// clears a hearth they did not place locks its owner out of their own
/// base — which is the shape of betrayal this record exists to be able to
/// count, and the shape whose whole meaning is whether the owner was
/// there.
///
/// **A hand's turrets, vending machine and key locks answer to the crews
/// that hand is on** (`turret::spares`, `key_crew_passes`): every crew
/// here its owner is on. So a leave or a clear withdraws them from that
/// crew — the leaver's from the crew they left, every other member's from
/// the clearer — and a rejoin gives them back. That is Rust's model, where
/// each turret and lock carries its own authorisation, and it is what keeps
/// a clear from handing the clearer every other member's guns.
#[allow(clippy::too_many_arguments)]
pub fn crew_op(
    deploys: &mut Deploys,
    p: &Player,
    cx: u16,
    cz: u16,
    level: u8,
    op: u8,
    events: &mut EventQueue,
) -> Option<u32> {
    let Some(h) = deploys.hearths[..deploys.hearth_count]
        .iter()
        .position(|hr| hr.cx == cx && hr.cz == cz && hr.level == level)
    else {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_HEARTH, 0);
        return None;
    };
    let (ax, az) = deploys.hearth_xz(&deploys.hearths[h]);
    let (px, pz) = player_xz(p);
    let (dx, dz) = (ax - px, az - pz);
    if dx * dx + dz * dz > crate::build::BUILD_REACH_M * crate::build::BUILD_REACH_M {
        events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_REACH, 0);
        return None;
    }
    // Read before the crew is borrowed for writing: the answer spans two
    // stores (the crew and the hearth's lock), and only the join asks it.
    let admitted = hearth_admits(&deploys.locks, &deploys.hearths[h], p.id);
    let crew = &mut deploys.hearths[h].crew;
    // Whether the crew's membership actually moved. The trust row rides
    // this and not the op's success, because one op succeeds while
    // changing nothing: a `CREW_LEAVE` is deliberately ungated — refusing
    // it would tell a stranger whether the crew knew them — so a hand that
    // was never on the list presses it, `remove` returns false, and the
    // announcement below still goes out. Returning the owner there would
    // log a betrayal for a button that did nothing, in a record whose
    // whole value is that its rows mean something.
    let moved;
    match op {
        // **A hearth takes its crew and whoever its lock remembers at full
        // rights; a bare one nobody is on is anyone's** ([`hearth_admits`],
        // hearth lock v0). Placing joins the crew, but the last member
        // leaving empties it, so the empty half is real: without a lock an
        // unclaimed thing is anyone's, and with one it stays the lock's.
        ACCESS_OP_CREW_JOIN => {
            if !admitted {
                events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_OWNER, 0);
                return None;
            }
            // `Already` is a re-press by a member: the list is unchanged,
            // so nothing was newly entrusted.
            match crew.add(p.id) {
                Added::Full => {
                    events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_AUTH_FULL, 0);
                    return None;
                }
                added => moved = added == Added::New,
            }
        }
        ACCESS_OP_CREW_LEAVE => {
            // Leaving is not gated: a hand the crew does not know is
            // already not on it, and a refusal there would tell a
            // stranger whether they were. `remove` returning false is
            // simply nothing happening.
            moved = crew.remove(p.id);
        }
        ACCESS_OP_CREW_CLEAR => {
            if !crew.contains(p.id) {
                events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_OWNER, 0);
                return None;
            }
            // Clear to the clearer, one operation. A bare `clear()` would
            // leave the hearth crewless for the instant between two
            // statements, and an empty crew is a hearth anyone may join.
            crew.reset_to(p.id);
            moved = true;
        }
        _ => {
            events.push(EV_DEPLOY_REFUSED, p.id, REFUSE_D_KIND, 0);
            return None;
        }
    }
    // The sender's own standing afterwards, absolute, to the sender only —
    // `EV_AUTH`'s existing shape, reused rather than duplicated. A crew
    // grant is full or nothing: there is no guest tier for building.
    let grant = if deploys.hearths[h].crew.contains(p.id) {
        lock::GRANT_FULL
    } else {
        lock::GRANT_NONE
    };
    events.push(
        EV_AUTH,
        crate::gather::cell_key(cx, cz),
        ((level as u32) << 16) | ((deploys.hearths[h].loc as u32) << 8) | grant as u32,
        p.id,
    );
    moved.then_some(deploys.hearths[h].owner)
}

/// The baked row of the code lock, if the loaded content has one. A table
/// with no lock row is inert content and the take verb simply returns
/// nothing — the same posture every other verb here takes toward the
/// `EMPTY` default (a shard booted without locks plays the game it played
/// before, wall 7).
fn lock_item(dc: &DeployContent, keyed: bool) -> Option<u16> {
    if keyed {
        return (dc.key_lock_item != NO_KEY_LOCK).then_some(dc.key_lock_item);
    }
    dc.defs[..dc.def_count as usize]
        .iter()
        .find(|d| d.arch == ARCH_LOCK && d.item != dc.key_lock_item)
        .map(|d| d.item)
}

/// The rate a **piece** of this material rots at, from the baked ladder.
/// Content that priced no ladder falls back to the flat rate, so a shard
/// on an older `balance.toml` plays exactly the game it played before —
/// a new table may add a rule, never silently change one (wall 7).
fn piece_decay_pct(dc: &DeployContent, material: u8) -> u32 {
    match dc.decay_pct.get(material as usize) {
        Some(&p) if p > 0 => p as u32,
        _ => DECAY_PCT_PER_PERIOD,
    }
}

/// Remove the piece at store index `i` and the deployable standing at the
/// exact same address (the door in the doorway, the box on the floor),
/// broadcasting both removals. **The one removal path**: decay reaches it
/// through the sweep, a raid through `damage_piece`, and neither can grow
/// a cascade the other lacks.
///
/// This is the single removal, not the structural one: a caller that took
/// the piece out of the world follows it with `build::collapse_from` so
/// what rested on it comes down too. `collapse_from` itself calls this and
/// must not, which is why the two are separate functions.
pub(crate) fn drop_piece(
    dc: &DeployContent,
    pieces: &mut Pieces,
    deploys: &mut Deploys,
    i: usize,
    shape: u8,
    events: &mut EventQueue,
) {
    let rec = pieces.entries()[i];
    // A slab the grid cannot name is read by its row, which leaves the
    // index with it.
    let posed = pieces
        .cols()
        .hulls()
        .find(crate::build::hull_key(rec.id))
        .copied()
        .filter(|h| h.hit.loc == crate::build::LOC_NONE);
    pieces.remove_at(i, shape);
    let (a, b) = rec.ev_addr();
    events.push(EV_PIECE_REMOVED, a, b | rec.row as u32, 0);
    // An edge piece takes the insert hung in it — the door in the doorway,
    // the bars in the window — which shares its address exactly (a posed
    // edge's spelled id, freeform W4).
    let at = rec.target();
    let edge = match posed {
        Some(h) => h.kind == crate::hull::HULL_EDGE,
        None => is_edge_loc(at.3),
    };
    if edge {
        if let Some(di) = deploys.entries[..deploys.len]
            .iter()
            .position(|d| (d.cx, d.cz, d.level, d.loc) == at)
        {
            drop_deploy(dc, pieces, deploys, di, events);
        }
        return;
    }
    // A plane takes whatever stood on it: every body deployable of its
    // storey whose rectangle the floors that remain no longer carry
    // (free placement — one may span two foundations, and loses its
    // footing with either). Walked from the back so a swap-remove only
    // ever moves a record this walk has already passed.
    let gone = match posed {
        Some(h) => Gone::Posed(h),
        None => Gone::Grid(rec.cx, rec.cz, rec.loc),
    };
    let cell = Rect::aligned(
        rec.cx as f32 * BUILD_CELL_M,
        rec.cz as f32 * BUILD_CELL_M,
        (rec.cx + 1) as f32 * BUILD_CELL_M,
        (rec.cz + 1) as f32 * BUILD_CELL_M,
    );
    let mut di = deploys.len;
    while di > 0 {
        di -= 1;
        let d = deploys.entries[di];
        if d.level != rec.level || is_edge_loc(d.loc) {
            continue;
        }
        let Some(r) = d.rect(dc.defs[d.row as usize].arch) else {
            continue;
        };
        // Carried with the removed piece and not without it. A deployable
        // on bare ground was never carried by a plane, so it stays whatever
        // was taken down beside it.
        let under = match posed {
            Some(h) => hull_crosses(&h, &r),
            None => r.overlaps(&cell),
        };
        if under
            && planes_cover(pieces.cols(), &r, d.level, gone)
            && !planes_cover(pieces.cols(), &r, d.level, Gone::Nothing)
        {
            drop_deploy(dc, pieces, deploys, di, events);
        }
    }
}

/// Remove the deployable at store index `di`, unsealing its doorway if it
/// was a door, and broadcast the removal. The other half of the one
/// removal path. The event names the record's owner in `c`, as the
/// placement did: the server re-tells a bag's owner their own-bag list
/// off it (`SUB_BAGS`), and this is the last moment the owner is known.
fn drop_deploy(
    dc: &DeployContent,
    pieces: &mut Pieces,
    deploys: &mut Deploys,
    di: usize,
    events: &mut EventQueue,
) {
    let rec = deploys.entries[di];
    deploys.remove_at(di, dc);
    if edge_insert(dc.defs[rec.row as usize].arch) {
        pieces.set_insert(
            rec.cx,
            rec.cz,
            rec.level,
            rec.loc,
            dc.defs[rec.row as usize].arch,
            false,
        );
    }
    // Its row in the collision index leaves with the record — the clear half of the
    // lockstep `place_deploy` set. Here rather than at each caller for
    // `remove_at_address`'s reason one block down: this is the one
    // removal path, and a row outliving its furnace would wall off an
    // empty cell forever.
    if crate::footprint::half_foot(dc.defs[rec.row as usize].arch).is_some() {
        pieces.del_solid(rec.cx, rec.cz, rec.level, rec.loc);
    }
    if lockable(dc.defs[rec.row as usize].arch) {
        // A lock dies with what it is bolted to (`DOORS.md` §2.2) — a
        // box's exactly as a door's. Here rather than at each caller,
        // because this is the one removal path — decay, a raid swing and
        // a collapsing doorway all arrive through it, and a lock left
        // behind at a dead address would silently refuse the next thing
        // built there.
        deploys
            .locks
            .remove_at_address(rec.cx, rec.cz, rec.level, rec.loc);
    }
    events.push(
        EV_DEPLOY_REMOVED,
        crate::gather::cell_key(rec.cx, rec.cz),
        ((rec.level as u32) << 16) | ((rec.loc as u32) << 8) | rec.row as u32,
        rec.owner,
    );
}

/// Take `amount` hp off the piece at store index `i` — the raid verb's
/// write (combat.rs picks the target, this owns the store). Broadcasts
/// `EV_STRUCT_HIT` with the hp left, then removes through `drop_piece` at
/// zero. Returns true when the piece fell.
///
/// hp is otherwise sim-only (build.rs) — a raid is the one case where the
/// number has to cross, because a wall that shows no progress under thirty
/// swings reads as an invulnerable wall.
#[allow(clippy::too_many_arguments)]
pub fn damage_piece(
    dc: &DeployContent,
    bc: &BuildContent,
    pieces: &mut Pieces,
    deploys: &mut Deploys,
    i: usize,
    amount: u16,
    budget: &mut usize,
    events: &mut EventQueue,
) -> bool {
    let rec = pieces.entries()[i];
    let mut left = rec.hp.saturating_sub(amount);
    if left == 0 && *budget == 0 {
        // The tick's removal budget is spent (limits.rs
        // `MAX_REMOVALS_PER_TICK`), so the wall stops at its last hp and
        // the next swing takes it. Deferring here rather than after the
        // subtraction is what keeps a standing piece's hp at 1 or more:
        // parking a 0-hp piece in the store would leave a wall that no
        // sweep removes and every swing re-reports as already broken.
        // The raider is told the truth — this hit reads as 0 dealt.
        left = 1;
    }
    let dealt = rec.hp - left;
    let (a, b) = rec.ev_addr();
    events.push(
        EV_STRUCT_HIT,
        a,
        b | rec.row as u32,
        ((dealt as u32) << 16) | left as u32,
    );
    if left == 0 {
        drop_piece(
            dc,
            pieces,
            deploys,
            i,
            bc.pieces[rec.row as usize].shape,
            events,
        );
        *budget -= 1;
        // Take the legs out and the base comes down: everything that
        // rested on this address is re-checked against the same support
        // rule that let it be placed (build.rs).
        crate::build::collapse_from(dc, bc, pieces, deploys, rec.addr(), budget, events);
        return true;
    }
    pieces.set_hp(i, left);
    false
}

/// Take `amount` hp off the deployable at store index `di`. The deployable
/// half of `damage_piece`, `STRUCT_DEPLOY_BIT` set on the wire so a client
/// knows which store the address names.
pub fn damage_deploy(
    dc: &DeployContent,
    pieces: &mut Pieces,
    deploys: &mut Deploys,
    di: usize,
    amount: u16,
    events: &mut EventQueue,
) -> bool {
    let rec = deploys.entries[di];
    if rec.owner == WORLD_OWNER {
        return false; // authored: the town's stations do not break
    }
    let left = rec.hp.saturating_sub(amount);
    let dealt = rec.hp - left;
    events.push(
        EV_STRUCT_HIT,
        crate::gather::cell_key(rec.cx, rec.cz),
        STRUCT_DEPLOY_BIT | ((rec.level as u32) << 16) | ((rec.loc as u32) << 8) | rec.row as u32,
        ((dealt as u32) << 16) | left as u32,
    );
    if left == 0 {
        drop_deploy(dc, pieces, deploys, di, events);
        return true;
    }
    deploys.entries[di].hp = left;
    false
}

/// **Grief protection** (upkeep v2; `reference/BUILDING.md` §5b): what a
/// destroyed hearth's stock still buys its base, drained at the end of the
/// tick from the park `Deploys::remove_at` fills — `World::tick` calls it
/// beside the box spill, for the spill's reason.
///
/// The reference's rule, Devblog 198 whole: *"when a cupboard with
/// resources in it is destroyed, it uses part or all of those resources to
/// purchase up to 24 hours of decay protection on all building blocks that
/// are currently connected to the building … Doing this multiple times will
/// not increase the time beyond 24 hours. Building blocks that are added
/// after the cupboard was destroyed will decay normally."* Without it,
/// breaking a hearth is the cheapest way to delete a base: every wall is
/// unpaid on the next sweep and a wooden base is gone in three hours.
///
/// Ours is that sentence **per material**, because our upkeep is: every
/// graded piece of the building is prepaid for as many periods as the dead
/// hearth's stock of the piece's own materials would have covered the
/// building's bill — capped at `grief_periods`. A stone-short cupboard
/// still buys its wooden walls their time, which is the case the reference
/// itself shipped a fix for in 2025. Prepaid is an upkeep clock ahead of
/// the hour: the sweep skips a piece whose `uh` has not been reached, so it
/// neither pays nor rots, and a second death raises the clock with `max`
/// rather than adding to it — never past the cap from now.
///
/// Bounded (wall 4): at most `MAX_GRIEF_PER_TICK` entries, each three
/// passes over the piece store and one capped walk (`claim::component_near`).
pub fn grieve(
    dc: &DeployContent,
    bc: &BuildContent,
    pieces: &mut Pieces,
    deploys: &mut Deploys,
    tick: u64,
) {
    let parked = deploys.grief_len;
    deploys.grief_len = 0;
    if dc.grief_periods == 0 || dc.mat_count == 0 {
        return;
    }
    let h_now = (tick / UPKEEP_PERIOD_TICKS) as u16;
    let mats = dc.mat_count as usize;
    for g in 0..parked {
        let rec = deploys.grief[g];
        let walk = crate::claim::component_near(pieces, rec.cx, rec.cz);
        let ours = |p: &crate::build::PieceRec| walk.holds(p.cx, p.cz);
        // The building's bill at its own size — the sweep's arithmetic.
        let graded = pieces.entries().iter().filter(|p| ours(p)).count() as u32;
        let t = crate::upkeep::tax(dc, graded);
        let mut cost = [0u64; HEARTH_STOCK_ROWS];
        for p in pieces.entries().iter().filter(|p| ours(p)) {
            for (m, c) in cost.iter_mut().enumerate().take(mats) {
                let def = &bc.pieces[p.row as usize];
                *c += row_cost(&def.costs[..def.n_costs as usize], dc.mats[m]) as u64;
            }
        }
        // Hours each material's stock covers at the day's rent, capped.
        let mut periods = [0u32; HEARTH_STOCK_ROWS];
        for m in 0..mats {
            // An unbilled material buys nothing: no piece here costs it.
            let day = t.per_day(cost[m]) as u64;
            periods[m] = (rec.stock[m] as u64 * PERIODS_PER_DAY as u64)
                .checked_div(day)
                .map_or(0, |p| p.min(dc.grief_periods as u64) as u32);
        }
        for i in 0..pieces.len() {
            let p = pieces.entries()[i];
            if !ours(&p) {
                continue;
            }
            let def = &bc.pieces[p.row as usize];
            // The least of its own materials: a piece of wood and stone is
            // protected while both last, as the sweep would charge it.
            let mut n: Option<u32> = None;
            for (m, &item) in dc.mats.iter().enumerate().take(mats) {
                if def
                    .costs
                    .iter()
                    .take(def.n_costs as usize)
                    .any(|&(it, cost)| it == item && cost > 0)
                {
                    n = Some(n.map_or(periods[m], |k| k.min(periods[m])));
                }
            }
            let until = h_now.saturating_add(n.unwrap_or(0) as u16);
            if n.unwrap_or(0) > 0 && p.uh < until {
                pieces.set_upkeep(i, p.hp, until);
            }
        }
    }
}

/// A build cost in material `item`, every row of it summed: what its rent
/// in that material is a fraction of.
fn row_cost(costs: &[(u16, u16)], item: u16) -> u32 {
    costs
        .iter()
        .filter(|&&(it, _)| it == item)
        .map(|&(_, cost)| cost as u32)
        .sum()
}

/// Whether a deployable pays rent like the pieces around it: a door or a
/// window or frame insert (Devblog 190, `reference/BUILDING.md` §4b). A box
/// on the floor does not — loose deployables are free under a stocked
/// hearth, as theirs are.
pub fn pays_rent(def: &DeployDef) -> bool {
    socket_shape(def.placement).is_some()
}

/// One hour's rent on `costs` (a build cost, `(item, units)` rows) at rent
/// hour `k`, charged to the hearths in `cover`.
///
/// **Per material, not all-or-nothing** (upkeep/decay v1,
/// `reference/BUILDING.md` §4). Each material is charged to the first
/// covering hearth in list order that can cover *that row*; the hour is
/// paid only if **every** row found a payer. Rows are charged as they are
/// found rather than after a whole-cost check, so a piece that pays three
/// rows and misses the fourth has still spent the three: the materials went
/// into the base, and the base still rots for want of the one that did not.
///
/// **The rent is the payer's** (upkeep v2): what a row costs is read off
/// the covering hearth's own base size (`upkeep::tax`), so the search asks
/// each candidate its own price rather than pricing once and shopping for a
/// stock. Most hours a cheap row owes nothing (`Tax::due` pays the day's
/// rent in whole units), but the hearth must still hold some of the
/// material: an empty one protects nothing.
fn pay_hour(
    dc: &DeployContent,
    deploys: &mut Deploys,
    cover: &[u16],
    costs: &[(u16, u16)],
    k: u64,
) -> bool {
    let mut all_paid = true;
    for m in 0..dc.mat_count as usize {
        let item = dc.mats[m];
        if !costs.iter().any(|&(it, cost)| it == item && cost > 0) {
            continue;
        }
        let cost = row_cost(costs, item);
        let due = |hi: u16| crate::upkeep::hearth_tax(dc, deploys, hi as usize).due(cost, k);
        let payer = cover
            .iter()
            .find(|&&hi| {
                let t = crate::upkeep::hearth_tax(dc, deploys, hi as usize);
                let need = if t.num == 0 { 0 } else { due(hi).max(1) };
                deploys.hearths[hi as usize].stock[m] >= need
            })
            .copied();
        match payer {
            Some(hi) => {
                let d = due(hi);
                deploys.hearths[hi as usize].stock[m] -= d;
            }
            None => all_paid = false,
        }
    }
    all_paid
}

/// Which hearths cover `(x, z)`, in hearth-list order, into `out`; how many.
fn covering(deploys: &Deploys, x: f32, z: f32, out: &mut [u16; MAX_HEARTHS]) -> usize {
    let mut n = 0usize;
    for hi in 0..deploys.hearth_count {
        if deploys.hearth_covers(hi, x, z) {
            out[n] = hi as u16;
            n += 1;
        }
    }
    n
}

/// Which hour of the rent's cycle a piece is on in its own hour `uh`: a
/// fixed per-address phase on top, so the pieces of a base pay their
/// fractional hours spread through the day rather than all in one hour
/// (`upkeep::Tax::due`).
fn rent_hour(cx: u16, cz: u16, level: u8, loc: u8, uh: u16) -> u64 {
    let key = ((cx as u64) << 32) | ((cz as u64) << 16) | ((level as u64) << 8) | loc as u64;
    (crate::rng::splitmix64(key) & 0xFFFF_FFFF) + uh as u64
}

/// One tick of the upkeep/decay sweep: advance each store's cursor by
/// `UPKEEP_SWEEP_PER_TICK` entries, processing due periods per entry
/// (charge from a covering hearth or decay; removal at 0 hp). Bounded
/// work, deterministic order (cursor + list order). Piece removal also
/// removes the deployable at the exact same address (the door in the
/// decayed doorway, the box on the decayed floor).
#[allow(clippy::too_many_arguments)]
pub fn upkeep_sweep(
    dc: &DeployContent,
    bc: &BuildContent,
    pieces: &mut Pieces,
    deploys: &mut Deploys,
    tick: u64,
    piece_cursor: &mut u32,
    deploy_cursor: &mut u32,
    budget: &mut usize,
    events: &mut EventQueue,
) {
    if dc.mat_count == 0 {
        return; // no upkeep materials priced: decay is off (inert table)
    }
    // The coverage cache every question below reads, refreshed at this
    // one fixed point in the tick — after the commands, before any query,
    // whether or not any entry is due. `claim::ClaimCache`'s doc carries
    // the determinism argument; what matters here is the order: no
    // coverage question is ever asked of a cache the tick's commands have
    // not been folded into.
    deploys.refresh_claims(pieces);
    let h_now = (tick / UPKEEP_PERIOD_TICKS) as u16;

    // --- pieces ---------------------------------------------------------
    let mut visits = 0usize;
    while visits < UPKEEP_SWEEP_PER_TICK && !pieces.is_empty() {
        visits += 1;
        let i = (*piece_cursor as usize) % pieces.len();
        *piece_cursor = ((i + 1) % pieces.len()) as u32;
        let rec = pieces.entries()[i];
        if rec.uh >= h_now {
            continue;
        }
        let def = bc.pieces[rec.row as usize];
        let (x, z) = cell_center(rec.cx, rec.cz);
        // Which hearths cover this piece, in hearth-list order — asked of
        // the cached claim volume (the base's own shape, `claim.rs`)
        // rather than a circle, which is the whole change: the far end of
        // a long base is covered because the structure reaches it, and a
        // detached shack inside the old radius is not. Asked once per
        // visit, outside the hour steps below, because the steps spend
        // stock and never move structure.
        let mut cover = [0u16; MAX_HEARTHS];
        let cover_n = covering(deploys, x, z, &mut cover);
        // Whether anything of a base stands over this piece — asked once
        // per visit for the reason `cover` is: the steps below spend stock
        // and never move structure (upkeep v2, `upkeep::inside`).
        let scale = crate::upkeep::scale(
            dc,
            crate::upkeep::piece_inside(
                pieces.cols(),
                rec.id,
                rec.cx,
                rec.cz,
                rec.level,
                rec.loc,
                def.shape,
            ),
        );
        let mut hp = rec.hp;
        let mut uh = rec.uh;
        let mut removed = false;
        let mut steps = 0u32;
        while uh < h_now && steps < SWEEP_CATCHUP_MAX {
            steps += 1;
            uh += 1;
            // The charge itself is `pay_hour`'s (per material, the rent the
            // payer's). What is the piece's own:
            //
            // **A hearth has to cover it at all**, before any row is
            // priced. Without this the per-row loop calls a piece paid
            // when it simply costs nothing, and an unpriced piece in open
            // ground would never rot — which is the old rule's one
            // property worth keeping: no hearth, no protection.
            //
            // Twig pays rent like every grade, as in Rust: a stocked
            // cupboard keeps it standing. It used to be excluded (a
            // scaffold as a draft), and twig stairs inside a stocked base
            // were gone within the hour (playtest 2026-10-19). Unpaid twig
            // still takes the ladder's 100 %/period.
            let all_paid = cover_n > 0
                && pay_hour(
                    dc,
                    deploys,
                    &cover[..cover_n],
                    &def.costs[..def.n_costs as usize],
                    rent_hour(rec.cx, rec.cz, rec.level, rec.loc, uh),
                );
            if !all_paid {
                let d = crate::upkeep::decay_step(def.hp, piece_decay_pct(dc, def.material), scale);
                if hp <= d {
                    hp = 0;
                    removed = true;
                    break;
                }
                hp -= d;
            }
        }
        if steps >= SWEEP_CATCHUP_MAX {
            uh = h_now; // bounded catch-up: the missed hours are forgiven
        }
        if removed {
            if *budget == 0 {
                // The tick's removal budget is spent (limits.rs
                // `MAX_REMOVALS_PER_TICK`). Defer *before* the removal and
                // before `set_upkeep`, so this entry keeps the hp and the
                // upkeep hour it came in with and the whole computation
                // above is simply redone next tick. Rewind the cursor onto
                // this entry rather than past it: the sweep advances by
                // visiting, and a deferred entry has not been served.
                //
                // `break`, not `return`: only the piece half spends this
                // budget. Deployable decay below removes at most one
                // record per visit with no cascade under it, so it is
                // already bounded by `UPKEEP_SWEEP_PER_TICK` and stopping
                // it here would be a second, unstated cap.
                *piece_cursor = i as u32;
                break;
            }
            // Same removal path a raid takes — cascade included, and the
            // structural collapse with it: a floor whose wall decayed out
            // from under it falls exactly as one a raider broke would.
            drop_piece(dc, pieces, deploys, i, def.shape, events);
            *budget -= 1;
            crate::build::collapse_from(dc, bc, pieces, deploys, rec.addr(), budget, events);
            *piece_cursor = (i as u32).min(pieces.len().saturating_sub(1) as u32);
        } else {
            pieces.set_upkeep(i, hp, uh);
        }
    }

    // --- deployables ----------------------------------------------------
    let mut visits = 0usize;
    while visits < UPKEEP_SWEEP_PER_TICK && deploys.len > 0 {
        visits += 1;
        let i = (*deploy_cursor as usize) % deploys.len;
        *deploy_cursor = ((i + 1) % deploys.len) as u32;
        let rec = deploys.entries[i];
        if rec.uh >= h_now || rec.owner == WORLD_OWNER {
            continue;
        }
        let def = dc.defs[rec.row as usize];
        let (x, z) = rec.place_xz(pieces.cols());
        let scale = crate::upkeep::scale(
            dc,
            crate::upkeep::deploy_inside(pieces.cols(), rec.cx, rec.cz, rec.level, rec.loc, x, z),
        );
        // A door or an insert pays its own build cost's rent like the
        // wall it sits in (`pays_rent`); asked of the claim once per visit
        // for the pieces' reason.
        let rent = pays_rent(&def);
        let mut cover = [0u16; MAX_HEARTHS];
        let cover_n = if rent {
            covering(deploys, x, z, &mut cover)
        } else {
            0
        };
        let mut hp = rec.hp;
        let mut uh = rec.uh;
        let mut removed = false;
        let mut steps = 0u32;
        while uh < h_now && steps < SWEEP_CATCHUP_MAX {
            steps += 1;
            uh += 1;
            // Covered by any stocked hearth ⇒ free (a loose deployable) or
            // charged (an insert); uncovered or unpaid ⇒ decay. An empty
            // hearth covers nothing, itself included.
            let paid = deploys.covering_hearth(x, z).is_some()
                && (!rent
                    || pay_hour(
                        dc,
                        deploys,
                        &cover[..cover_n],
                        &def.costs[..def.n_costs as usize],
                        rent_hour(rec.cx, rec.cz, rec.level, rec.loc, uh),
                    ));
            if !paid {
                // The flat rate: a deployable has no build material, so
                // the ladder has nothing to key on (`piece_decay_pct`) —
                // but a box under a roof is inside as a wall is.
                let d = crate::upkeep::decay_step(def.hp, DECAY_PCT_PER_PERIOD, scale);
                if hp <= d {
                    hp = 0;
                    removed = true;
                    break;
                }
                hp -= d;
            }
        }
        if steps >= SWEEP_CATCHUP_MAX {
            uh = h_now;
        }
        if removed {
            drop_deploy(dc, pieces, deploys, i, events);
            *deploy_cursor = (i as u32).min(deploys.len.saturating_sub(1) as u32);
        } else {
            deploys.entries[i].hp = hp;
            deploys.entries[i].uh = uh;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::{BuildContent, Pieces, LOC_PLANE, REFUSE_B_SPOT, REFUSE_B_UNPRICED};
    use crate::gather::ItemStack;
    use crate::limits::MAX_REMOVALS_PER_TICK;

    /// One tick's structural removal budget, as `World::tick` hands it
    /// out — these fixtures never approach it (build.rs owns the tests
    /// that do).
    fn tick_budget() -> usize {
        MAX_REMOVALS_PER_TICK
    }

    use crate::movement::Body;
    use crate::world::{EventQueue, Player};

    const SEED: u64 = 20260731;

    /// The solved authored sites for `SEED`, memoized.
    ///
    /// `terrain::haven` is a few thousand `height` taps and these cases call
    /// the carved-ground path from nearly every assertion, so resolving it
    /// once per suite is the difference between a fast test and a slow one.
    /// It is a pure function of the seed, so caching it cannot change a result.
    fn hv() -> &'static crate::terrain::Haven {
        static HV: std::sync::OnceLock<crate::terrain::Haven> = std::sync::OnceLock::new();
        HV.get_or_init(|| crate::terrain::haven(SEED))
    }
    const CX: u16 = 682;
    const CZ: u16 = 682;

    /// The probe fixture at a flat rent of each row's whole cost every hour
    /// (2400 %/day, no ladder), so a charge test reads in whole units at any
    /// phase instead of `Tax::due`'s fractional days.
    fn hourly() -> DeployContent {
        let mut d = DeployContent::probe_fixture();
        d.upkeep_pct_per_day = 2400;
        d.upkeep_step_count = 0;
        d
    }

    fn player_at_cell(cx: u16, cz: u16, items: &[(u16, u16)]) -> Player {
        let mut p = Player {
            id: 7,
            active: true,
            body: Body::at(
                SEED,
                hv(),
                (cx as f32 + 0.5) * crate::build::BUILD_CELL_M,
                (cz as f32 + 0.5) * crate::build::BUILD_CELL_M,
            ),
            ..Player::default()
        };
        for (i, &(item, count)) in items.iter().enumerate() {
            p.inv[i] = ItemStack {
                item,
                count,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            };
        }
        p
    }

    fn last(ev: &EventQueue) -> (u8, u32, u32, u32) {
        let e = ev.entries()[ev.len() - 1];
        (e.code, e.a, e.b, e.c)
    }

    /// A foundation at (cx, cz) so foundation-class placement has support.
    fn founded(bc: &BuildContent, pieces: &mut Pieces, p: &mut Player, cx: u16, cz: u16) {
        let mut ev = EventQueue::default();
        crate::build::place(
            SEED,
            hv(),
            bc,
            &Deploys::new(),
            pieces,
            p,
            0,
            0,
            cx,
            cz,
            0,
            LOC_PLANE,
            false,
            0,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_PIECE_PLACED);
    }

    /// The probe fixture's **stone** foundation: row 0's rung, and the
    /// row every fixture here stands on when the question is upkeep.
    /// Named once so the hp assertions and the two builders cannot drift
    /// apart (`build::BuildContent::probe_fixture`).
    const GRADED_FOUNDATION: usize = 5;

    /// `founded`, then committed to stone — a foundation the upkeep sweep
    /// can actually charge. Twig is never upkept and therefore never
    /// protected (twig v0), so a test asking *what a hearth pays for*
    /// cannot ask it of a scaffold: the answer is "nothing" before the
    /// claim is consulted. Row 5 is row 0's stone rung and carries row 0's
    /// cost exactly, so every charge in this module's arithmetic comments
    /// still reads 5 × item 0.
    fn founded_graded(bc: &BuildContent, pieces: &mut Pieces, p: &mut Player, cx: u16, cz: u16) {
        founded(bc, pieces, p, cx, cz);
        let mut ev = EventQueue::default();
        crate::build::upgrade(
            bc,
            &Deploys::new(),
            pieces,
            p,
            cx,
            cz,
            0,
            LOC_PLANE,
            crate::build::MAT_STONE,
            &mut ev,
        );
        assert_eq!(
            pieces.find(cx, cz, 0, LOC_PLANE).unwrap().row,
            GRADED_FOUNDATION as u8,
            "the fixture foundation never reached its stone rung"
        );
    }

    /// A rug lies under anything (`layers`): a bench goes down on one and a
    /// rug goes down under one, while two rugs still refuse each other.
    #[test]
    fn a_rug_layers_under_anything_but_a_rug() {
        let mut dc = DeployContent::probe_fixture();
        let rug = dc.def_count as u8;
        dc.defs[rug as usize] = DeployDef {
            arch: ARCH_RUG,
            ..dc.defs[1]
        };
        dc.def_count += 1;
        let pieces = Pieces::new();
        let at = |row: u8| DeployRec {
            cx: CX,
            cz: CZ,
            loc: BODY_LOCS[0],
            row,
            ..DeployRec::default()
        };
        let site = |recs: &[DeployRec], arch: u8| {
            body_site(
                SEED,
                hv(),
                pieces.cols(),
                recs,
                &dc,
                PLACE_ANY,
                arch,
                CX,
                CZ,
                0,
                crate::footprint::Pose::CENTRE,
            )
        };
        assert!(site(&[at(1)], ARCH_RUG).is_ok(), "a rug under a bench");
        assert!(site(&[at(rug)], ARCH_WORKBENCH).is_ok(), "a bench on a rug");
        assert_eq!(site(&[at(rug)], ARCH_RUG), Err(REFUSE_D_SPOT));
        assert_eq!(site(&[at(1)], ARCH_WORKBENCH), Err(REFUSE_D_SPOT));
    }

    #[test]
    fn placement_classes_enforce_their_support() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (2, 5), (3, 5), (4, 5), (5, 5)]);

        // Hearth (foundation class) on bare terrain refuses.
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_SUPPORT);

        // Bag (ground class) on bare terrain places and pays its item.
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            3,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);
        assert_eq!(inv_count(&p.inv, 5), 4, "bag item consumed");

        // Occupied address refuses.
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            3,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_SPOT);

        // Foundation next door, hearth on it places; ground bag on the
        // foundation refuses (ground means terrain), and an any-class bench
        // on the same spot refuses because the hearth stands there.
        founded(&bc, &mut pieces, &mut p, CX + 1, CZ);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            0,
            CX + 1,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);
        assert_eq!(deploys.hearths().len(), 1);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            3,
            CX + 1,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_TERRAIN, "ground means terrain");
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            1,
            CX + 1,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_SPOT, "the hearth stands there");

        // Door needs a doorway edge piece: none ⇒ support refusal; a wall
        // there is still not a doorway.
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            2,
            CX + 1,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_SUPPORT);
        crate::build::place(
            SEED,
            hv(),
            &bc,
            &deploys,
            &mut pieces,
            &mut p,
            0,
            1,
            CX + 1,
            CZ,
            0,
            LOC_EDGE_XLO,
            false,
            0,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_PIECE_PLACED);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            2,
            CX + 1,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_SUPPORT, "a wall is not a doorway");

        // Bad row, wrong loc, empty pocket.
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            9,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_KIND);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            3,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_SPOT);
        let mut poor = player_at_cell(CX + 2, CZ, &[]);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut poor,
            0,
            3,
            CX + 2,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_COST);
    }

    #[test]
    fn hearth_claims_and_overlap_refuse() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut own = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (2, 9)]);
        founded(&bc, &mut pieces, &mut own, CX, CZ);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut own,
            0,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);

        // A stranger inside the radius: pieces refuse with the claim
        // reason, deploys too; outside the radius both work.
        let mut foe = player_at_cell(CX + 2, CZ, &[(0, 99), (1, 99), (5, 5)]);
        foe.id = 8;
        crate::build::place(
            SEED,
            hv(),
            &bc,
            &deploys,
            &mut pieces,
            &mut foe,
            0,
            0,
            CX + 2,
            CZ,
            0,
            LOC_PLANE,
            false,
            0,
            &mut ev,
        );
        assert_eq!(
            last(&ev),
            (
                crate::world::EV_BUILD_REFUSED,
                8,
                crate::build::REFUSE_B_CLAIM,
                0
            )
        );
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut foe,
            0,
            3,
            CX + 2,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_CLAIM);
        // ~30 m away (10 cells): outside the 24 m radius.
        let far = CX + 10;
        let mut foe_far = player_at_cell(far, CZ, &[(0, 99), (1, 99), (5, 5)]);
        foe_far.id = 8;
        crate::build::place(
            SEED,
            hv(),
            &bc,
            &deploys,
            &mut pieces,
            &mut foe_far,
            0,
            0,
            far,
            CZ,
            0,
            LOC_PLANE,
            false,
            0,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_PIECE_PLACED);

        // The owner may keep building inside their own radius…
        crate::build::place(
            SEED,
            hv(),
            &bc,
            &deploys,
            &mut pieces,
            &mut own,
            0,
            0,
            CX + 1,
            CZ,
            0,
            LOC_PLANE,
            false,
            0,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_PIECE_PLACED);
        // …but not stack a second hearth inside the first's radius.
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut own,
            0,
            0,
            CX + 1,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_OVERLAP);
    }

    #[test]
    fn bag_cap_holds_per_owner() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(5, 20)]);
        let mut placed = 0usize;
        // Cells along +x within reach of a moving player.
        for k in 0..BAG_CAP as u16 + 1 {
            p.body = Body::at(
                SEED,
                hv(),
                (CX + k) as f32 * crate::build::BUILD_CELL_M + 1.5,
                CZ as f32 * crate::build::BUILD_CELL_M + 1.5,
            );
            place_deploy(
                SEED,
                hv(),
                &dc,
                &bc,
                &mut pieces,
                &mut deploys,
                &mut p,
                0,
                3,
                CX + k,
                CZ,
                0,
                LOC_PLANE,
                crate::footprint::Pose::CENTRE,
                &mut ev,
            );
            if last(&ev).0 == crate::world::EV_DEPLOY_PLACED {
                placed += 1;
            }
        }
        assert_eq!(placed, BAG_CAP);
        assert_eq!(last(&ev).2, REFUSE_D_BAG_CAP);
        // Every one of them places ready: the cap is how many answers a
        // player may stack, and a stack that had to warm up would make the
        // cap mean something else on the first death after a build.
        assert!(
            deploys.bag_ready().iter().all(|&r| r == 0),
            "a freshly placed bag must be ready for the next death"
        );
    }

    /// The knob is spoken in minutes (ALPHA §1 / DECISIONS §open, "bag
    /// cooldown · cap": 5 min) and the sim only owns ticks, so the literal
    /// the registry gate pins is checked against the arithmetic it stands
    /// for. Change `TICK_HZ` and this fires — which is the point: a
    /// cooldown that silently became eight minutes because the tick rate
    /// moved is a knob nobody spoke.
    #[test]
    fn the_cooldown_is_five_minutes_of_ticks() {
        assert_eq!(
            BAG_COOLDOWN_TICKS,
            5 * 60 * crate::limits::TICK_HZ as u64,
            "BAG_COOLDOWN_TICKS is no longer the 5 minutes DECISIONS.md §open declares"
        );
    }

    /// Three bags of one owner, and the scan takes the nearest to the body
    /// — then refuses to take it twice. Bag geometry, at the level the
    /// world cannot see: `World::respawn` only ever asks this one question
    /// and this is where the answer is made.
    #[test]
    fn the_nearest_ready_bag_answers_and_is_then_spent() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(5, 20)]);
        // Three bags in a row along +x, placed near-then-far so "nearest"
        // cannot be satisfied by "first in the store".
        for k in [0u16, 2, 4] {
            p.body = Body::at(
                SEED,
                hv(),
                (CX + k) as f32 * crate::build::BUILD_CELL_M + 1.5,
                CZ as f32 * crate::build::BUILD_CELL_M + 1.5,
            );
            place_deploy(
                SEED,
                hv(),
                &dc,
                &bc,
                &mut pieces,
                &mut deploys,
                &mut p,
                0,
                3,
                CX + k,
                CZ,
                0,
                LOC_PLANE,
                crate::footprint::Pose::CENTRE,
                &mut ev,
            );
            assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);
        }
        assert_eq!(deploys.len(), 3);
        let center = |cx: u16| cell_center(cx, CZ);

        // Die beside the far bag: the far bag answers, not the first one.
        let (fx, fz) = center(CX + 4);
        assert_eq!(
            deploys
                .claim_bag(&dc, 7, fx, fz, 100)
                .map(|d| (d.cx, d.cz, d.level)),
            Some((CX + 4, CZ, 0)),
            "the scan did not take the bag nearest the body"
        );
        // …and it is spent for exactly the cooldown, so the same death
        // point now walks to the next-nearest instead.
        assert_eq!(
            deploys
                .claim_bag(&dc, 7, fx, fz, 100)
                .map(|d| (d.cx, d.cz, d.level)),
            Some((CX + 2, CZ, 0)),
            "a bag answered twice inside its own cooldown"
        );
        // One tick before it wakes it is still spent; on its own tick it
        // answers again. Off-by-one on a five-minute timer is the kind of
        // bug that only ever shows up in someone's raid.
        let ready = 100 + BAG_COOLDOWN_TICKS;
        assert_eq!(
            deploys
                .claim_bag(&dc, 7, fx, fz, ready - 1)
                .map(|d| (d.cx, d.cz, d.level)),
            Some((CX, CZ, 0)),
            "the far bag woke early"
        );
        assert_eq!(
            deploys
                .claim_bag(&dc, 7, fx, fz, ready)
                .map(|d| (d.cx, d.cz, d.level)),
            Some((CX + 4, CZ, 0)),
            "the far bag did not wake on the tick its cooldown named"
        );
    }

    /// Someone else's bag is not an answer, and neither is nothing. Both
    /// verdicts are `None`, which is what puts the body back on the ring.
    #[test]
    fn a_foreign_bag_is_not_your_bag() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let (x, z) = cell_center(CX, CZ);

        // Nothing placed at all.
        assert_eq!(deploys.claim_bag(&dc, 7, x, z, 0), None);

        let mut p = player_at_cell(CX, CZ, &[(5, 20)]);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            3,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);
        assert_eq!(
            deploys.claim_bag(&dc, 8, x, z, 0),
            None,
            "a stranger woke on someone else's bag — the owner check is the \
             whole of base ownership here"
        );
        // The refused scan must not have spent the owner's bag either.
        assert_eq!(
            deploys
                .claim_bag(&dc, 7, x, z, 0)
                .map(|d| (d.cx, d.cz, d.level)),
            Some((CX, CZ, 0))
        );
    }

    /// A named bag wakes you there even when another is nearer; naming a
    /// stranger's bag falls back to your own nearest.
    #[test]
    fn a_named_bag_beats_the_nearest_and_a_foreign_name_does_not() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        for (owner, cx) in [(7u32, CX), (7, CX + 4), (8, CX + 8)] {
            let mut p = player_at_cell(cx, CZ, &[(5, 20)]);
            p.id = owner;
            place_deploy(
                SEED,
                hv(),
                &dc,
                &bc,
                &mut pieces,
                &mut deploys,
                &mut p,
                0,
                3,
                cx,
                CZ,
                0,
                LOC_PLANE,
                crate::footprint::Pose::CENTRE,
                &mut ev,
            );
            assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);
        }
        let (fx, fz) = cell_center(CX + 4, CZ);
        assert_eq!(
            deploys
                .claim_bag_at(&dc, 7, (CX, CZ, 0), fx, fz, 0)
                .map(|d| (d.cx, d.cz)),
            Some((CX, CZ)),
            "the pick lost to the nearest bag"
        );
        assert_eq!(
            deploys
                .claim_bag_at(&dc, 7, (CX + 8, CZ, 0), fx, fz, 0)
                .map(|d| (d.cx, d.cz)),
            Some((CX + 4, CZ)),
            "a stranger's bag was named and taken"
        );
    }

    /// A workbench is not a bed. Every other archetype is invisible to the
    /// scan, so a base full of boxes still wakes you on the ring.
    #[test]
    fn only_a_bag_answers_a_death() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        // Row 1 is the workbench (PLACE_ANY, so bare ground holds it).
        let mut p = player_at_cell(CX, CZ, &[(3, 5)]);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            1,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);
        let (x, z) = cell_center(CX, CZ);
        assert_eq!(
            deploys.claim_bag(&dc, 7, x, z, 0),
            None,
            "a workbench answered a death"
        );
    }

    #[test]
    fn feed_fills_stock_and_upkeep_charges_it() {
        let dc = hourly();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 600), (1, 80), (2, 1)]);
        founded_graded(&bc, &mut pieces, &mut p, CX, CZ);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);

        // Feed: a whole FEED_CHUNK of item 0 (600 held, less the
        // foundation's and the hearth's price), all 80 of item 1.
        feed(&dc, &mut deploys, &mut p, CX, CZ, 0, &mut ev);
        assert_eq!(last(&ev).0, crate::world::EV_STOCK);
        assert_eq!(deploys.hearths()[0].stock[0], FEED_CHUNK);
        assert_eq!(deploys.hearths()[0].stock[1], 80);
        // Feeding an address with no hearth refuses.
        feed(&dc, &mut deploys, &mut p, CX + 3, CZ, 0, &mut ev);
        assert_eq!(last(&ev).2, REFUSE_D_HEARTH);

        // Cross one upkeep period: the foundation (cost 5 × item 0, a whole
        // cost an hour at `hourly`'s rent) pays from stock; nothing decays.
        let mut pc = 0u32;
        let mut dcur = 0u32;
        let tick = UPKEEP_PERIOD_TICKS + 1;
        upkeep_sweep(
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            tick,
            &mut pc,
            &mut dcur,
            &mut tick_budget(),
            &mut ev,
        );
        assert_eq!(deploys.hearths()[0].stock[0], FEED_CHUNK - 5);
        assert_eq!(pieces.len(), 1);
        assert_eq!(
            pieces.entries()[0].hp,
            bc.pieces[GRADED_FOUNDATION].hp,
            "paid pieces keep hp"
        );
    }

    /// The crew takes stock back out, a feed's chunk at a time and only what
    /// fits; a stranger is refused, and a row past the table is no row.
    #[test]
    fn the_crew_takes_stock_back_and_a_stranger_cannot() {
        let dc = hourly();
        let gc = crate::gather::GatherContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 600), (1, 80), (2, 1)]);
        founded_graded(&bc, &mut pieces, &mut p, CX, CZ);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        feed(&dc, &mut deploys, &mut p, CX, CZ, 0, &mut ev);
        assert_eq!(deploys.hearths()[0].stock[1], 80);
        let held = |p: &Player, item| crate::craft::inv_count(&p.inv, item);
        let before = held(&p, dc.mats[1]);

        take_stock(&dc, &gc, &mut deploys, &mut p, (CX, CZ, 0), 1, &mut ev);
        assert_eq!(last(&ev).0, crate::world::EV_STOCK);
        assert_eq!(deploys.hearths()[0].stock[1], 0, "all 80 came back");
        assert_eq!(held(&p, dc.mats[1]), before + 80);

        let mut stranger = player_at_cell(CX, CZ, &[]);
        stranger.id = p.id + 1;
        take_stock(
            &dc,
            &gc,
            &mut deploys,
            &mut stranger,
            (CX, CZ, 0),
            0,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_OWNER, "only the crew takes");
        assert_eq!(deploys.hearths()[0].stock[0], FEED_CHUNK);

        take_stock(&dc, &gc, &mut deploys, &mut p, (CX, CZ, 0), 3, &mut ev);
        assert_eq!(last(&ev).2, REFUSE_D_KIND, "a row past the table");

        // A full pack takes nothing and loses nothing.
        for s in p.inv.iter_mut() {
            *s = ItemStack {
                item: 9,
                count: 1,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            };
        }
        take_stock(&dc, &gc, &mut deploys, &mut p, (CX, CZ, 0), 0, &mut ev);
        assert_eq!(
            deploys.hearths()[0].stock[0],
            FEED_CHUNK,
            "nothing left the hearth"
        );
    }

    #[test]
    fn unpaid_pieces_decay_away_and_take_their_deployable() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (3, 5)]);
        founded(&bc, &mut pieces, &mut p, CX, CZ);
        // A workbench (any-class) on the foundation.
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            1,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);

        // No hearth anywhere: the foundation decays 5 hp (5% of 100) per
        // period. 100 hp ⇒ gone by period 20; sweep with catch-up 4 needs
        // 5 passes over distinct hours.
        let mut pc = 0u32;
        let mut dcur = 0u32;
        for hour in 1..=20u64 {
            upkeep_sweep(
                &dc,
                &bc,
                &mut pieces,
                &mut deploys,
                hour * UPKEEP_PERIOD_TICKS + 1,
                &mut pc,
                &mut dcur,
                &mut tick_budget(),
                &mut ev,
            );
            if pieces.is_empty() {
                break;
            }
        }
        assert!(pieces.is_empty(), "unpaid foundation never decayed away");
        assert!(
            deploys.is_empty(),
            "the workbench on the decayed foundation must go with it"
        );
        let codes: Vec<u8> = ev.entries().iter().map(|e| e.code).collect();
        assert!(codes.contains(&crate::world::EV_PIECE_REMOVED));
        assert!(codes.contains(&crate::world::EV_DEPLOY_REMOVED));
    }

    /// **Twig pays rent and keeps its shelter**, as in Rust: a stocked
    /// hearth charges a twig piece like any grade and the piece stands.
    /// (Until 2026-10-20 twig was never charged and rotted in an hour
    /// under a full hearth; twig stairs in a stocked base vanished.)
    #[test]
    fn twig_stands_under_a_full_hearth_and_pays_for_it() {
        let dc = hourly();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 250), (1, 250), (2, 2)]);

        // A committed foundation under the hearth, and a twig wall on it.
        founded_graded(&bc, &mut pieces, &mut p, CX, CZ);
        crate::build::place(
            SEED,
            hv(),
            &bc,
            &deploys,
            &mut pieces,
            &mut p,
            0,
            1,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            false,
            0,
            &mut ev,
        );
        assert_eq!(
            bc.pieces[pieces.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().row as usize].material,
            crate::build::MAT_TWIG
        );
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(deploys.hearths().len(), 1);
        // Stocked to the ceiling in both materials: there is nothing this
        // hearth could be short of.
        deploys.hearths_mut()[0].stock = [STOCK_MAX; HEARTH_STOCK_ROWS];

        sweep_once(&dc, &bc, &mut pieces, &mut deploys, UPKEEP_PERIOD_TICKS + 1);

        let twig = pieces
            .find(CX, CZ, 0, LOC_EDGE_XLO)
            .expect("the twig wall stands");
        assert_eq!(twig.hp, bc.pieces[twig.row as usize].hp, "and lost nothing");
        assert_eq!(
            pieces.find(CX, CZ, 0, LOC_PLANE).unwrap().hp,
            bc.pieces[GRADED_FOUNDATION].hp,
            "the graded piece on the same claim was paid for as ever"
        );
        // Charged, not merely spared: more came out of stock than the
        // foundation's rent alone.
        let spent = STOCK_MAX - deploys.hearths()[0].stock[0];
        assert!(
            spent > bc.pieces[GRADED_FOUNDATION].costs[0].1 as u32,
            "the twig wall paid its rent too ({spent})"
        );
    }

    /// **A door pays rent like the wall it hangs in** (Devblog 190,
    /// `reference/BUILDING.md` §4b): its own build cost, out of the hearth
    /// that covers it, and the hearth's bill says so. Short of one of its
    /// materials it rots while the stone doorway around it stays paid.
    #[test]
    fn a_door_pays_its_rent_and_rots_without_it() {
        let dc = hourly();
        let mut bc = BuildContent::probe_fixture();
        // A stone doorway for the door to hang in: the fixture's only one is
        // twig, which no stock protects.
        bc.pieces[bc.piece_count as usize] = crate::build::PieceDef {
            shape: crate::build::SHAPE_DOORWAY,
            material: crate::build::MAT_STONE,
            hp: 150,
            n_costs: 1,
            costs: [(0, 4), (0, 0)],
        };
        bc.piece_count += 1;
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 600), (1, 250), (2, 1), (4, 1)]);
        founded_graded(&bc, &mut pieces, &mut p, CX, CZ);
        crate::build::place(
            SEED,
            hv(),
            &bc,
            &deploys,
            &mut pieces,
            &mut p,
            0,
            3,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            false,
            0,
            &mut ev,
        );
        crate::build::upgrade(
            &bc,
            &deploys,
            &mut pieces,
            &mut p,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::build::MAT_STONE,
            &mut ev,
        );
        let doorway = pieces.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap();
        assert_eq!(
            bc.pieces[doorway.row as usize].material,
            crate::build::MAT_STONE
        );
        for (row, loc) in [(2u16, LOC_EDGE_XLO), (0, LOC_PLANE)] {
            place_deploy(
                SEED,
                hv(),
                &dc,
                &bc,
                &mut pieces,
                &mut deploys,
                &mut p,
                0,
                row,
                CX,
                CZ,
                0,
                loc,
                crate::footprint::Pose::CENTRE,
                &mut ev,
            );
            assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED, "row {row}");
        }
        let door = |d: &Deploys| {
            d.entries()
                .iter()
                .find(|r| r.row == 2)
                .expect("the door")
                .hp
        };
        deploys.hearths_mut()[0].stock = [STOCK_MAX; HEARTH_STOCK_ROWS];

        // An hour at `hourly`'s rent charges each its whole cost.
        sweep_once(&dc, &bc, &mut pieces, &mut deploys, UPKEEP_PERIOD_TICKS + 1);
        assert_eq!(STOCK_MAX - deploys.hearths()[0].stock[0], 5 + 4 + 40);
        assert_eq!(STOCK_MAX - deploys.hearths()[0].stock[1], 8);
        // And a day's bill is the foundation's, the doorway's and the door's.
        let day = crate::upkeep::bill(&dc, &bc, &pieces, &deploys, 0);
        assert_eq!(day[0], (5 + 4 + 40) * 24);
        assert_eq!(day[1], 8 * 24, "item 1 is the door's alone");
        assert_eq!(door(&deploys), dc.defs[2].hp, "paid, so whole");

        // Out of the door's second material: the door rots, the doorway
        // and foundation (item 0 only) stay paid.
        deploys.hearths_mut()[0].stock[1] = 0;
        sweep_once(
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            2 * UPKEEP_PERIOD_TICKS + 1,
        );
        assert!(door(&deploys) < dc.defs[2].hp, "an unpaid door rots");
        assert_eq!(pieces.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().hp, 150);
    }

    #[test]
    fn covered_deployables_are_free_uncovered_ones_decay() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 250), (1, 99), (2, 1), (5, 5)]);
        founded_graded(&bc, &mut pieces, &mut p, CX, CZ);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        feed(&dc, &mut deploys, &mut p, CX, CZ, 0, &mut ev);
        // A bag inside the radius and one far outside it.
        p.body = Body::at(
            SEED,
            hv(),
            (CX + 2) as f32 * crate::build::BUILD_CELL_M + 1.5,
            CZ as f32 * crate::build::BUILD_CELL_M + 1.5,
        );
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            3,
            CX + 2,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);
        let far = CX + 40;
        p.body = Body::at(
            SEED,
            hv(),
            far as f32 * crate::build::BUILD_CELL_M + 1.5,
            CZ as f32 * crate::build::BUILD_CELL_M + 1.5,
        );
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            3,
            far,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(
            last(&ev).0,
            crate::world::EV_DEPLOY_PLACED,
            "the far bag was refused: {:?}",
            last(&ev)
        );

        let near_hp = deploys.find(CX + 2, CZ, 0, LOC_PLANE).unwrap().hp;
        let mut pc = 0u32;
        let mut dcur = 0u32;
        upkeep_sweep(
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            UPKEEP_PERIOD_TICKS + 1,
            &mut pc,
            &mut dcur,
            &mut tick_budget(),
            &mut ev,
        );
        assert_eq!(
            deploys.find(CX + 2, CZ, 0, LOC_PLANE).unwrap().hp,
            near_hp,
            "covered deployables pay nothing and lose nothing"
        );
        let far_rec = deploys.find(far, CZ, 0, LOC_PLANE).unwrap();
        assert!(
            far_rec.hp < dc.defs[3].hp,
            "uncovered deployables decay ({} vs {})",
            far_rec.hp,
            dc.defs[3].hp
        );
    }

    /// A corridor of foundations `n` cells long from `(100, 100)`, a
    /// hearth on the first cell with `stock` of material row 0 — the
    /// long-base fixture the shape tests below share. Built by writing
    /// the stores directly, for `Pieces::insert_for_test`'s stated
    /// reason: the verbs ask the claim, and these tests are about it.
    ///
    /// **Row 5, the STONE foundation, not row 0.** These tests ask what a
    /// hearth protects, and since twig v0 the answer for a twig piece is
    /// "nothing, ever" — a corridor of scaffold would rot end to end
    /// whatever the claim said, and every one of them would pass for the
    /// wrong reason or fail for one. Row 5 costs the same item 0 the
    /// hearth is stocked with here.
    fn corridor(bc: &BuildContent, n: u16, stock: u32) -> (Pieces, Deploys) {
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        for cx in 100..100 + n {
            pieces.insert_for_test(cx, 100, 0, LOC_PLANE, GRADED_FOUNDATION as u8, bc);
        }
        deploys.push_hearth_for_test(100, 100, 0, 7);
        deploys.hearths_mut()[0].stock[0] = stock;
        (pieces, deploys)
    }

    fn sweep_once(
        dc: &DeployContent,
        bc: &BuildContent,
        pieces: &mut Pieces,
        deploys: &mut Deploys,
        tick: u64,
    ) {
        let mut ev = EventQueue::default();
        let (mut pc, mut dcur) = (0u32, 0u32);
        upkeep_sweep(
            dc,
            bc,
            pieces,
            deploys,
            tick,
            &mut pc,
            &mut dcur,
            &mut tick_budget(),
            &mut ev,
        );
    }

    /// The upkeep sweep asks the base's own shape now, not a circle
    /// (old `NOW.md` §0aa item 1, `git show 9a069f4:NOW.md`). A corridor twenty cells long puts its far
    /// end 57 m from the hearth: under `HEARTH_RADIUS_M` that end rotted
    /// with a stocked hearth standing at the near one; under the cached
    /// claim volume every cell is covered, because the structure reaches
    /// it — which is the sentence privilege v1 already bought the build
    /// verbs.
    #[test]
    fn upkeep_covers_the_far_end_of_a_long_base() {
        let dc = hourly();
        let bc = BuildContent::probe_fixture();
        let (mut pieces, mut deploys) = corridor(&bc, 20, 1_000);
        // Pin the fixture's meaning against constant drift: the far cell
        // must genuinely outrun the old circle.
        const {
            assert!(
                19.0 * crate::build::BUILD_CELL_M > HEARTH_RADIUS_M,
                "the fixture no longer outruns the circle it is about"
            )
        };
        sweep_once(&dc, &bc, &mut pieces, &mut deploys, UPKEEP_PERIOD_TICKS + 1);
        for p in pieces.entries() {
            assert_eq!(
                p.hp, bc.pieces[GRADED_FOUNDATION].hp,
                "cell {} went unpaid on a base its own hearth reaches",
                p.cx
            );
        }
        assert_eq!(
            deploys.hearths()[0].stock[0],
            1_000 - 20 * 5,
            "and every cell paid its row rather than being covered free"
        );
    }

    /// The inverse gate: a detached piece — and a detached deployable —
    /// inside the old 24 m circle but outside the base's 16 m cushion is
    /// NOT covered any more. The circle over-claimed open ground on every
    /// side a base does not extend to; the shape does not.
    #[test]
    fn a_detached_neighbor_inside_the_old_circle_is_not_covered() {
        let dc = hourly();
        let bc = BuildContent::probe_fixture();
        let (mut pieces, mut deploys) = corridor(&bc, 1, 1_000);
        // Seven cells is 21 m: inside the circle, outside the cushion —
        // pinned, so a constant move cannot quietly hollow this test.
        let d = 7.0 * crate::build::BUILD_CELL_M;
        assert!(
            d <= HEARTH_RADIUS_M && d > crate::claim::PRIV_CUSHION_M,
            "the fixture distance no longer separates circle from cushion"
        );
        pieces.insert_for_test(107, 100, 0, LOC_PLANE, GRADED_FOUNDATION as u8, &bc);
        // A workbench the same distance the other way, on open ground.
        assert!(deploys.insert(
            DeployRec {
                cx: 100,
                cz: 107,
                level: 0,
                loc: LOC_PLANE,
                pose: Pose::CENTRE,
                row: 1,
                owner: 7,
                hp: dc.defs[1].hp,
                uh: 0,
                open: false,
                has_lock: false,
                locked: false,
                dmg: 0,
                keyed: false,
                skin: 0,
            },
            0,
        ));
        sweep_once(&dc, &bc, &mut pieces, &mut deploys, UPKEEP_PERIOD_TICKS + 1);
        assert_eq!(
            pieces.find(100, 100, 0, LOC_PLANE).unwrap().hp,
            bc.pieces[GRADED_FOUNDATION].hp,
            "the piece the base is made of is paid for"
        );
        assert!(
            pieces.find(107, 100, 0, LOC_PLANE).unwrap().hp < bc.pieces[GRADED_FOUNDATION].hp,
            "a detached piece the structure does not reach decays, however \
             close the hearth stands"
        );
        assert!(
            deploys.find(100, 107, 0, LOC_PLANE).unwrap().hp < dc.defs[1].hp,
            "and so does a detached deployable"
        );
        assert_eq!(
            deploys.hearths()[0].stock[0],
            1_000 - 5,
            "only the piece inside the shape was charged"
        );
    }

    /// The cache-invalidation mutant-killer old `NOW.md` §0aa item 2 asked
    /// for: place, sweep, demolish the corridor, sweep — the second sweep
    /// must see the shrunk shape. Delete any link in the invalidation
    /// chain (the gen bump in `Pieces::remove_at`, the stamp compare, the
    /// refresh call at the sweep's top) and the far piece stays covered
    /// by structure that is no longer there, and this test reddens.
    #[test]
    fn the_sweep_sees_a_demolished_base_shrink() {
        let dc = hourly();
        let bc = BuildContent::probe_fixture();
        let (mut pieces, mut deploys) = corridor(&bc, 10, 1_000);
        // The far cell is 27 m out: outside the circle AND outside the
        // lone foundation's cushion, so after the demolition below only
        // the shape argument can protect or rot it.
        const { assert!(9.0 * crate::build::BUILD_CELL_M > HEARTH_RADIUS_M) };
        sweep_once(&dc, &bc, &mut pieces, &mut deploys, UPKEEP_PERIOD_TICKS + 1);
        assert_eq!(
            pieces.find(109, 100, 0, LOC_PLANE).unwrap().hp,
            bc.pieces[GRADED_FOUNDATION].hp,
            "before the demolition the far end is covered"
        );
        assert_eq!(deploys.hearths()[0].stock[0], 1_000 - 10 * 5);
        // Demolish the corridor between — the same `remove_at` every
        // removal path funnels through, so the gen bump under test is the
        // one the live verbs exercise.
        for cx in 101..109u16 {
            let i = pieces.find_index(cx, 100, 0, LOC_PLANE).unwrap();
            let shape = bc.pieces[pieces.entries()[i].row as usize].shape;
            pieces.remove_at(i, shape);
        }
        sweep_once(
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            2 * UPKEEP_PERIOD_TICKS + 1,
        );
        assert_eq!(
            pieces.find(100, 100, 0, LOC_PLANE).unwrap().hp,
            bc.pieces[GRADED_FOUNDATION].hp,
            "the cell the hearth stands on is still covered"
        );
        assert!(
            pieces.find(109, 100, 0, LOC_PLANE).unwrap().hp < bc.pieces[GRADED_FOUNDATION].hp,
            "the second sweep must see the shrunk shape — a far piece the \
             demolition detached has to rot, and if it did not, the claim \
             cache was not invalidated"
        );
    }

    /// A −x strafe at yaw 0 (forward +Z, right +X — the collide.rs
    /// test convention).
    fn walk_minus_x() -> crate::input::InputFrame {
        crate::input::InputFrame {
            seq: 1,
            move_x: -127,
            ..crate::input::InputFrame::default()
        }
    }

    /// Foundation + doorway (build row 3) + door (deploy row 2) on the
    /// low-x edge of (CX, CZ); returns the acting player.
    fn doored(
        bc: &BuildContent,
        dc: &DeployContent,
        pieces: &mut Pieces,
        deploys: &mut Deploys,
        ev: &mut EventQueue,
    ) -> Player {
        let mut p = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (4, 2), (7, 2)]);
        founded(bc, pieces, &mut p, CX, CZ);
        crate::build::place(
            SEED,
            hv(),
            bc,
            deploys,
            pieces,
            &mut p,
            0,
            3,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            false,
            0,
            ev,
        );
        assert_eq!(last(ev).0, crate::world::EV_PIECE_PLACED, "doorway lands");
        place_deploy(
            SEED,
            hv(),
            dc,
            bc,
            pieces,
            deploys,
            &mut p,
            0,
            2,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            ev,
        );
        assert_eq!(last(ev).0, crate::world::EV_DEPLOY_PLACED, "door lands");
        p
    }

    /// Walk a fresh body −x through the doorway; the x it pins at.
    fn walk_x_after(pieces: &Pieces) -> f32 {
        let mut b = crate::movement::Body::at(
            SEED,
            hv(),
            CX as f32 * crate::build::BUILD_CELL_M + 1.5,
            CZ as f32 * crate::build::BUILD_CELL_M + 1.5,
        );
        let f = walk_minus_x();
        // The door is what this fixture is about; a pine standing where it
        // walks is not (occupy::Barren).
        let mut occ = crate::occupy::Scratch::barren();
        for _ in 0..120 {
            crate::movement::step(SEED, hv(), pieces.cols(), &mut occ.occupants(), &mut b, &f);
        }
        b.qx as f32 * crate::movement::POS_XZ_Q
    }

    /// The door and the doorway it hangs in have the *same* address, and
    /// this is the gate on the bit that tells them apart.
    ///
    /// `place_deploy`'s `PLACE_DOORWAY` arm requires the piece at the
    /// identical `(cx, cz, level, loc)`, so the two stores overlap here by
    /// construction rather than by accident. A repair that read the wrong
    /// store would find a real record at a real address, price it against
    /// a real row, take real materials and mend the wrong thing — every
    /// step of it looking correct. Nothing else in the payload could catch
    /// that, which is why the bit is on the wire and not inferred.
    #[test]
    fn the_deploy_bit_mends_the_door_and_leaves_the_doorway_alone() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = doored(&bc, &dc, &mut pieces, &mut deploys, &mut ev);

        let di = deploys
            .find_index(CX, CZ, 0, LOC_EDGE_XLO)
            .expect("the door");
        let pi = pieces
            .find_index(CX, CZ, 0, LOC_EDGE_XLO)
            .expect("the doorway");
        deploys.set_hp(di, 30);
        pieces.set_hp(pi, 50);
        let wood = crate::craft::inv_count(&p.inv, 0);
        let cloth = crate::craft::inv_count(&p.inv, 1);

        crate::build::repair(
            &bc,
            &dc,
            &mut deploys,
            &mut pieces,
            &mut p,
            true,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
        );
        assert_eq!(
            deploys.entries()[di].hp,
            60,
            "the DOOR is what the set bit names, and it stands at its \
             baked 60"
        );
        assert_eq!(
            pieces.entries()[pi].hp,
            50,
            "and the doorway at the same address is untouched — mending it \
             here would be the whole bug this bit exists to prevent"
        );
        // 40 units over 60 hp, 30 missing, at 100%: 20. The second row is
        // 8 over the same, which is 4 — a deployable priced from its
        // recipe, not from the one crafted item placing it took.
        assert_eq!(crate::craft::inv_count(&p.inv, 0), wood - 20);
        assert_eq!(crate::craft::inv_count(&p.inv, 1), cloth - 4);

        crate::build::repair(
            &bc,
            &dc,
            &mut deploys,
            &mut pieces,
            &mut p,
            false,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
        );
        assert_eq!(
            pieces.entries()[pi].hp,
            100,
            "and the clear bit reaches the doorway, at the same address"
        );
        // The piece table's own row: 3 units over 100 hp, 50 missing = 2,
        // and only the one item, so the door's second row is not charged.
        assert_eq!(crate::craft::inv_count(&p.inv, 0), wood - 22);
        assert_eq!(crate::craft::inv_count(&p.inv, 1), cloth - 4);
    }

    /// The bit selects a store; it does not fall back to the other one.
    ///
    /// A plain wall has no deployable at its address. Asking to repair a
    /// deployable there must refuse rather than quietly mend the wall,
    /// because a client that had the wrong idea about what it was aiming
    /// at should be told, not served.
    #[test]
    fn a_deploy_repair_at_a_piece_only_address_refuses() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 99), (1, 99)]);
        founded(&bc, &mut pieces, &mut p, CX, CZ);
        crate::build::place(
            SEED,
            hv(),
            &bc,
            &deploys,
            &mut pieces,
            &mut p,
            0,
            1,
            CX,
            CZ,
            0,
            LOC_EDGE_ZLO,
            false,
            0,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_PIECE_PLACED, "the wall lands");
        let pi = pieces
            .find_index(CX, CZ, 0, LOC_EDGE_ZLO)
            .expect("the wall");
        pieces.set_hp(pi, 40);
        let wood = crate::craft::inv_count(&p.inv, 0);

        crate::build::repair(
            &bc,
            &dc,
            &mut deploys,
            &mut pieces,
            &mut p,
            true,
            CX,
            CZ,
            0,
            LOC_EDGE_ZLO,
            &mut ev,
        );
        assert_eq!(
            last(&ev),
            (crate::world::EV_BUILD_REFUSED, p.id, REFUSE_B_SPOT, 0),
            "no deployable stands there, and the piece at the same address \
             is not a substitute for one"
        );
        assert_eq!(pieces.entries()[pi].hp, 40, "the wall is untouched");
        assert_eq!(crate::craft::inv_count(&p.inv, 0), wood, "and unpaid for");
    }

    /// A row that quotes no price is refused, not mended free.
    ///
    /// `DeployDef::n_costs` is 0 whenever the bake found no recipe for the
    /// deployable's item. Both cost loops in `repair` iterate `n_costs`
    /// rows, so without this refusal the check loop passes vacuously, the
    /// take loop takes nothing, and the hp assignment still runs — a full
    /// heal for free, on a path where every individual step looks right.
    #[test]
    fn an_unpriced_deployable_refuses_rather_than_mending_free() {
        let mut dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = doored(&bc, &dc, &mut pieces, &mut deploys, &mut ev);
        let di = deploys
            .find_index(CX, CZ, 0, LOC_EDGE_XLO)
            .expect("the door");
        deploys.set_hp(di, 30);
        let wood = crate::craft::inv_count(&p.inv, 0);

        // Content with no recipe behind this door: the row still has hp
        // and an item, it simply has no price.
        dc.defs[2].n_costs = 0;
        crate::build::repair(
            &bc,
            &dc,
            &mut deploys,
            &mut pieces,
            &mut p,
            true,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
        );
        assert_eq!(
            last(&ev),
            (crate::world::EV_BUILD_REFUSED, p.id, REFUSE_B_UNPRICED, 0),
            "an unpriced row is refused by name"
        );
        assert_eq!(
            deploys.entries()[di].hp,
            30,
            "and the door stays damaged — a free mend is the one outcome \
             this refusal exists to make impossible"
        );
        assert_eq!(crate::craft::inv_count(&p.inv, 0), wood);
    }

    #[test]
    fn door_places_closed_toggles_open_and_reseals() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = doored(&bc, &dc, &mut pieces, &mut deploys, &mut ev);
        let wall_x = CX as f32 * crate::build::BUILD_CELL_M;

        // Placed closed: sim state, the shut bit, and the walk agree.
        assert!(!deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().open);
        assert!(
            !deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().has_lock
                && !deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().locked,
            "a door places BARE (lock v1) — the security is what costs"
        );
        assert_eq!(pieces.cols().get(CX, CZ).shut_xlo, 1);
        assert!(
            walk_x_after(&pieces) >= wall_x,
            "a closed door must block the doorway opening"
        );

        // Use opens: EV_DOOR announces, the same walk passes.
        use_door(
            &dc,
            &mut pieces,
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
        );
        assert_eq!(
            last(&ev),
            (
                crate::world::EV_DOOR,
                crate::gather::cell_key(CX, CZ),
                // open, no lock — the announcement is the whole door,
                // absolute (lock v1: has_lock << 2 | locked << 1 | open).
                (LOC_EDGE_XLO as u32) << 8 | 1,
                7
            )
        );
        assert!(deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().open);
        assert_eq!(pieces.cols().get(CX, CZ).shut_xlo, 0);
        assert!(
            walk_x_after(&pieces) < wall_x - 0.5,
            "an open door must pass like an empty doorway"
        );

        // Use again reseals.
        use_door(
            &dc,
            &mut pieces,
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
        );
        assert_eq!(last(&ev).2 & 1, 0, "EV_DOOR carries open = 0");
        assert_eq!(pieces.cols().get(CX, CZ).shut_xlo, 1);
        assert!(
            walk_x_after(&pieces) >= wall_x,
            "reclosed door blocks again"
        );
    }

    /// Bolt the probe fixture's code lock (row 4) onto the door `doored`
    /// hung, and arm it with `code`. Returns nothing: every assertion the
    /// callers make is about the store, which is where the truth is.
    fn locked_door(
        dc: &DeployContent,
        deploys: &mut Deploys,
        p: &mut Player,
        code: u16,
        ev: &mut EventQueue,
    ) {
        let bc = BuildContent::probe_fixture();
        let mut pieces_unused = Pieces::new();
        let _ = &mut pieces_unused;
        let _ = &bc;
        lock_op(
            dc,
            &GatherContent::probe_fixture(),
            &ColIndex::new(),
            deploys,
            p,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::deploy::ACCESS_OP_SET_CODE,
            code,
            0,
            ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
    }

    /// The whole lock v1 access model on one door: bare, then bolted, then
    /// armed, then shared two ways.
    #[test]
    fn a_bare_door_is_anyones_and_a_lock_is_what_claims_it() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let gc = GatherContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = doored(&bc, &dc, &mut pieces, &mut deploys, &mut ev);
        let mut stranger = player_at_cell(CX, CZ, &[]);
        stranger.id = 9;

        // Bare: the stranger works it, which is the reference's rule and
        // the reason a lock costs anything at all.
        use_door(
            &dc,
            &mut pieces,
            &mut deploys,
            &mut stranger,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
        );
        assert_eq!(
            last(&ev).0,
            crate::world::EV_DOOR,
            "a bare door is anyone's"
        );
        assert!(deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().open);

        // Bolt one on. Placing the lock mints no deploy record — it is a
        // record *about* one — and the door announces its new bit.
        let before = deploys.len();
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(deploys.len(), before, "a lock is not a deployable record");
        assert_eq!(deploys.locks().len(), 1, "it is a lock record");
        let d = deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap();
        assert!(d.has_lock && !d.locked, "bolted on, not yet armed");
        assert_eq!(
            last(&ev).2 & 7,
            4 | 1,
            "EV_DOOR carries has_lock << 2 over the open leaf"
        );

        // Unarmed, it still lets everyone through: arming is set_code.
        assert!(deploys.lock_passes(CX, CZ, 0, LOC_EDGE_XLO, stranger.id));

        // Arm it. Now the stranger bounces — and knocks.
        locked_door(&dc, &mut deploys, &mut p, 1234, &mut ev);
        assert!(deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().locked);
        let open_before = deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().open;
        use_door(
            &dc,
            &mut pieces,
            &mut deploys,
            &mut stranger,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_OWNER),
            "a locked door refuses a hand it does not know"
        );
        assert_eq!(
            ev.entries()[ev.len() - 2].code,
            crate::world::EV_KNOCK,
            "and the refusal KNOCKS — the one channel a locked-out player has"
        );
        assert_eq!(
            deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().open,
            open_before,
            "the leaf did not move"
        );

        // The code is the mechanic: entering it authorizes, it does not
        // open. The door does not move on this press.
        let open_at_entry = deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().open;
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut stranger,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::deploy::ACCESS_OP_ENTER,
            1234,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2 & 0xff, last(&ev).3),
            (
                crate::world::EV_AUTH,
                crate::lock::GRANT_FULL as u32,
                stranger.id
            ),
            "a correct code announces the grant, to its sender only"
        );
        assert_eq!(
            deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().open,
            open_at_entry,
            "entering a code is not opening a door"
        );
        use_door(
            &dc,
            &mut pieces,
            &mut deploys,
            &mut stranger,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
        );
        assert_eq!(
            last(&ev).0,
            crate::world::EV_DOOR,
            "and thereafter the door simply works"
        );
    }

    /// A wrong code costs hp, escalating, and never the last point of it.
    #[test]
    fn a_wrong_code_shocks_and_the_eighth_shuts_the_keypad() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let gc = GatherContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = doored(&bc, &dc, &mut pieces, &mut deploys, &mut ev);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        locked_door(&dc, &mut deploys, &mut p, 1234, &mut ev);

        let mut raider = player_at_cell(CX, CZ, &[]);
        raider.id = 9;
        raider.hp = 100;
        raider.hp_max = 100;
        let wrong = |deploys: &mut Deploys, r: &mut Player, ev: &mut EventQueue| {
            lock_op(
                &dc,
                &gc,
                &ColIndex::new(),
                deploys,
                r,
                CX,
                CZ,
                0,
                LOC_EDGE_XLO,
                crate::deploy::ACCESS_OP_ENTER,
                4321,
                0,
                ev,
                &mut [ItemStack::default(); INV_SLOTS],
            );
        };
        wrong(&mut deploys, &mut raider, &mut ev);
        assert_eq!(raider.hp, 95, "the first miss is one step");
        assert_eq!(last(&ev).2, REFUSE_D_CODE);
        wrong(&mut deploys, &mut raider, &mut ev);
        assert_eq!(raider.hp, 85, "the second is two");
        for _ in 0..6 {
            wrong(&mut deploys, &mut raider, &mut ev);
        }
        assert_eq!(
            last(&ev).2,
            REFUSE_D_LOCKOUT,
            "the eighth miss shuts the keypad"
        );
        // ...and the *correct* code is refused while it is shut, which is
        // the point of a lockout.
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut raider,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::deploy::ACCESS_OP_ENTER,
            1234,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(last(&ev).2, REFUSE_D_LOCKOUT);
        assert!(!deploys.lock_passes(CX, CZ, 0, LOC_EDGE_XLO, raider.id));

        // The floor: a body cannot be finished by a keypad.
        raider.hp = 1;
        wrong(&mut deploys, &mut raider, &mut ev);
        assert_eq!(raider.hp, 1, "a lock may maim, never kill");
    }

    /// The lock verb's shape: full-rights ops bounce for a stranger, the
    /// address must hold a door and a lock, and reach is the door's own.
    #[test]
    fn lock_ops_bounce_on_rights_reach_and_a_missing_lock() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let gc = GatherContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = doored(&bc, &dc, &mut pieces, &mut deploys, &mut ev);

        // No lock on the door yet: every op says so, rather than saying
        // "not yours" — a client that could not tell those apart would
        // prompt for a code at a door with no keypad.
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::deploy::ACCESS_OP_UNLOCK,
            0,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(last(&ev).2, REFUSE_D_NO_LOCK);

        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        // One lock per door.
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_HAS_LOCK);
        locked_door(&dc, &mut deploys, &mut p, 1234, &mut ev);

        // A stranger may not arm, disarm, or unbolt it.
        let mut stranger = player_at_cell(CX, CZ, &[]);
        stranger.id = 9;
        for op in [
            crate::deploy::ACCESS_OP_SET_CODE,
            crate::deploy::ACCESS_OP_SET_GUEST,
            crate::deploy::ACCESS_OP_LOCK,
            crate::deploy::ACCESS_OP_UNLOCK,
            crate::deploy::ACCESS_OP_TAKE,
        ] {
            lock_op(
                &dc,
                &gc,
                &ColIndex::new(),
                &mut deploys,
                &mut stranger,
                CX,
                CZ,
                0,
                LOC_EDGE_XLO,
                op,
                1111,
                0,
                &mut ev,
                &mut [ItemStack::default(); INV_SLOTS],
            );
            assert_eq!(last(&ev).2, REFUSE_D_OWNER, "op {op} is full-rights");
        }
        assert_eq!(deploys.locks().len(), 1, "and the lock is still on");

        // The two refusals the use verb bounces with, unchanged.
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::deploy::ACCESS_OP_UNLOCK,
            0,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(last(&ev).2, REFUSE_D_DOOR, "no door at that address");
        let mut far = player_at_cell(CX + 7, CZ, &[]);
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut far,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::deploy::ACCESS_OP_UNLOCK,
            0,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(last(&ev).2, REFUSE_D_REACH, "a lock has the build reach");
        assert!(
            deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().locked,
            "a refused op leaves the bit where it was"
        );

        // Taking it off returns the item and makes the door anyone's.
        let held = crate::craft::inv_count(&p.inv, 7);
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::deploy::ACCESS_OP_TAKE,
            0,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(deploys.locks().len(), 0);
        assert_eq!(
            crate::craft::inv_count(&p.inv, 7),
            held + 1,
            "the item comes back"
        );
        let d = deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap();
        assert!(!d.has_lock && !d.locked, "and both mirror bits cleared");
        assert!(deploys.lock_passes(CX, CZ, 0, LOC_EDGE_XLO, stranger.id));
    }

    /// Pickup v1: a deployable comes back up any time you may build
    /// there, and comes up **empty or not at all**.
    #[test]
    fn a_strangers_bag_does_not_come_up_on_open_ground() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let gc = GatherContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (5, 1)]);
        // A sleeping bag (row 3, item 5) on unclaimed ground.
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            3,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(deploys.len(), 1, "{:?}", last(&ev));
        let mut stranger = player_at_cell(CX, CZ, &[]);
        stranger.id = 9;
        let mut lift = |who: &mut Player, ev: &mut EventQueue| {
            pick_up(
                &dc,
                &gc,
                &mut pieces,
                &mut deploys,
                who,
                0,
                CX,
                CZ,
                0,
                LOC_PLANE,
                ev,
                &mut [ItemStack::default(); INV_SLOTS],
            )
        };
        lift(&mut stranger, &mut ev);
        assert_eq!(last(&ev), (EV_DEPLOY_REFUSED, 9, REFUSE_D_OWNER, 0));
        assert_eq!(crate::craft::inv_count(&stranger.inv, 5), 0);
        lift(&mut p, &mut ev);
        assert_eq!(crate::craft::inv_count(&p.inv, 5), 1, "its owner lifts it");
    }

    #[test]
    fn a_skinned_deployable_keeps_its_skin_through_place_and_pick_up() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let gc = GatherContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        // Two workbenches (item 3): a plain one first, the skinned one in
        // hand. The one in hand is the one that stands.
        let mut p = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (3, 1), (3, 1)]);
        p.inv[3].skin = 21;
        p.frame.sel = 3;
        founded(&bc, &mut pieces, &mut p, CX, CZ);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            1,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(deploys.len(), 1);
        assert_eq!(deploys.entries()[0].skin, 21, "it stands in its skin");
        assert_eq!(p.inv[3], ItemStack::default(), "the held stack was placed");
        assert_eq!((p.inv[2].item, p.inv[2].skin), (3, 0), "not the plain one");

        p.inv[2] = ItemStack::default();
        pick_up(
            &dc,
            &gc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(deploys.len(), 0);
        let back = p.inv.iter().find(|s| s.item == 3 && s.count > 0);
        assert_eq!(back.map(|s| s.skin), Some(21), "and comes back wearing it");
    }

    #[test]
    fn a_deployable_comes_back_up_and_a_full_one_does_not() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let gc = GatherContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (2, 2), (3, 2)]);
        founded(&bc, &mut pieces, &mut p, CX, CZ);

        // A workbench (row 1, item 3) on the foundation. No hearth stands,
        // so the ground is unclaimed and anyone in reach may lift it —
        // which is `DOORS.md` §5's rule and the reason a hearth is worth
        // placing at all.
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            1,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(deploys.len(), 1);
        let held = crate::craft::inv_count(&p.inv, 3);
        let mut stranger = player_at_cell(CX, CZ, &[]);
        stranger.id = 9;
        pick_up(
            &dc,
            &gc,
            &mut pieces,
            &mut deploys,
            &mut stranger,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(deploys.len(), 0, "unclaimed furniture is anyone's");
        assert_eq!(
            crate::craft::inv_count(&stranger.inv, 3),
            1,
            "and the item goes to the hand that lifted it"
        );
        assert_eq!(
            crate::craft::inv_count(&p.inv, 3),
            held,
            "not to the placer"
        );

        // A hearth with stock in it refuses: lifting it would take the
        // stock with it.
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(deploys.hearths().len(), 1);
        deploys.hearths_mut()[0].stock[0] = 5;
        pick_up(
            &dc,
            &gc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_NOT_EMPTY)
        );
        assert_eq!(deploys.hearths().len(), 1, "and it is still standing");
        deploys.hearths_mut()[0].stock[0] = 0;
        pick_up(
            &dc,
            &gc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(deploys.hearths().len(), 0, "emptied, it lifts");
    }

    /// A locked door cannot be lifted out of its frame by a hand the lock
    /// does not know — without this, every code lock in the game is
    /// defeated by picking up what it is bolted to.
    #[test]
    fn a_lock_guards_the_door_against_being_picked_up() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let gc = GatherContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = doored(&bc, &dc, &mut pieces, &mut deploys, &mut ev);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        locked_door(&dc, &mut deploys, &mut p, 1234, &mut ev);

        let mut stranger = player_at_cell(CX, CZ, &[]);
        stranger.id = 9;
        pick_up(
            &dc,
            &gc,
            &mut pieces,
            &mut deploys,
            &mut stranger,
            0,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_OWNER),
            "the lock is what says whose door it is, and lifting is a way \
             through it"
        );
        assert_eq!(deploys.len(), 1, "the door is still hanging");

        // The hand the lock knows lifts it, and the lock comes up as a
        // second item rather than being destroyed with the frame.
        let doors = crate::craft::inv_count(&p.inv, 4);
        let locks = crate::craft::inv_count(&p.inv, 7);
        pick_up(
            &dc,
            &gc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(deploys.len(), 0);
        assert_eq!(deploys.locks().len(), 0, "and the lock came off with it");
        assert_eq!(crate::craft::inv_count(&p.inv, 4), doors + 1, "the door");
        assert_eq!(crate::craft::inv_count(&p.inv, 7), locks + 1, "the lock");
    }

    /// `probe_fixture` plus a storage box on row 6 (item 8). A local
    /// fixture rather than a new shipped row, deliberately: the replay
    /// golden is read off worlds built from `probe_fixture`, and a row
    /// nothing in the probe script places would still move `def_count`
    /// under it for no exercised behaviour.
    fn boxed_fixture() -> DeployContent {
        let mut d = DeployContent::probe_fixture();
        // Slot **7**, item **9** — both one past what the shared fixture
        // spends, which is the whole contract of this helper: append a row
        // the probe script never places rather than shadow one it does.
        // It sat at 6/8 until the recycler took those (recycler v0), and
        // moving it was not optional — a bespoke fixture that quietly
        // replaces a shared row makes four box tests pass while asserting
        // something about a different object.
        d.defs[7] = DeployDef {
            arch: ARCH_BOX,
            placement: PLACE_FOUNDATION,
            hp: 60,
            matter: MATTER_WOOD,
            item: 9,
            n_costs: 0,
            costs: [(0, 0); MAX_DEPLOY_COSTS],
        };
        d.def_count = 8;
        d
    }

    /// `GatherContent::probe_fixture` with a stack ladder for the box
    /// item above — without one, `pick_up`'s give-back hands item 9 to
    /// `inv_add` at a ceiling of zero and the box silently drops.
    fn boxed_gather() -> GatherContent {
        let mut g = GatherContent::probe_fixture();
        g.stack_max[9] = 100;
        g
    }

    /// A foundation at (CX, CZ) with a box (row 7) standing on it, placed
    /// by the returned player — `doored`'s shape, one storey lower.
    fn boxed(
        bc: &BuildContent,
        dc: &DeployContent,
        pieces: &mut Pieces,
        deploys: &mut Deploys,
        ev: &mut EventQueue,
    ) -> Player {
        let mut p = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (9, 2), (7, 2)]);
        founded(bc, pieces, &mut p, CX, CZ);
        place_deploy(
            SEED,
            hv(),
            dc,
            bc,
            pieces,
            deploys,
            &mut p,
            0,
            7,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            ev,
        );
        assert_eq!(last(ev).0, crate::world::EV_DEPLOY_PLACED, "box lands");
        p
    }

    /// Locks on boxes (`DOORS.md` §9.8): the box takes the door's lock —
    /// same store, same ops, same mirror bits — at its own plane address.
    #[test]
    fn a_code_lock_bolts_onto_a_box_and_the_same_ops_run() {
        let dc = boxed_fixture();
        let bc = BuildContent::probe_fixture();
        let gc = boxed_gather();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = boxed(&bc, &dc, &mut pieces, &mut deploys, &mut ev);

        // Bolt the lock (row 5) onto the box's plane address. No deploy
        // record is minted — a lock is a record about one — and the box's
        // record announces its new bit on the door lane.
        let before = deploys.len();
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(deploys.len(), before, "a lock is not a deployable record");
        assert_eq!(deploys.locks().len(), 1, "it is a lock record");
        let d = deploys.find(CX, CZ, 0, LOC_PLANE).unwrap();
        assert!(d.has_lock && !d.locked, "bolted on, not yet armed");
        assert_eq!(
            (last(&ev).0, last(&ev).2 & 7),
            (crate::world::EV_DOOR, 4),
            "EV_DOOR carries has_lock << 2, open 0 — a box has no leaf"
        );
        assert!(
            deploys.lock_passes(CX, CZ, 0, LOC_PLANE, 999),
            "unarmed, it still lets everyone through"
        );

        // Arm it. The mirror follows the store, exactly as a door's does.
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::deploy::ACCESS_OP_SET_CODE,
            1234,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert!(deploys.locks.is_locked(CX, CZ, 0, LOC_PLANE));
        assert!(
            deploys.find(CX, CZ, 0, LOC_PLANE).unwrap().locked,
            "the locked bit mirrors via is_locked"
        );
        let mut stranger = player_at_cell(CX, CZ, &[]);
        stranger.id = 9;
        assert!(!deploys.lock_passes(CX, CZ, 0, LOC_PLANE, stranger.id));

        // The guest code grants the same tier it grants at a door.
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::deploy::ACCESS_OP_SET_GUEST,
            4321,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut stranger,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::deploy::ACCESS_OP_ENTER,
            4321,
            1,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2 & 0xff),
            (crate::world::EV_AUTH, crate::lock::GRANT_GUEST as u32),
            "the guest code authorizes at a box exactly as at a door"
        );
        assert!(deploys.lock_passes(CX, CZ, 0, LOC_PLANE, stranger.id));

        // Unlocking reopens it to everyone — a shop's counter chest.
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::deploy::ACCESS_OP_UNLOCK,
            0,
            2,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert!(!deploys.locks.is_locked(CX, CZ, 0, LOC_PLANE));
        assert!(!deploys.find(CX, CZ, 0, LOC_PLANE).unwrap().locked);
        assert!(deploys.lock_passes(CX, CZ, 0, LOC_PLANE, 424242));
    }

    /// The lock refuses every archetype `lockable` does not name — an
    /// oven is a container with the same shape of address, and the arm
    /// that widened for boxes must not have widened for it.
    #[test]
    fn a_lock_refuses_an_oven_for_support() {
        let dc = boxed_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        // A fire (row 4, ground class) on bare terrain at the cell.
        let mut p = player_at_cell(CX, CZ, &[(6, 2), (7, 2)]);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            4,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED, "fire lands");

        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(
            last(&ev).2,
            REFUSE_D_SUPPORT,
            "a fire is not a thing a lock bolts to"
        );
        assert_eq!(deploys.locks().len(), 0);
    }

    /// The pickup rule a locked door already has, verified at a box: a
    /// locked deployable cannot be lifted by a hand its lock does not
    /// know, and the owner's pickup takes the lock record with the box.
    #[test]
    fn a_lock_guards_the_box_against_being_picked_up() {
        let dc = boxed_fixture();
        let bc = BuildContent::probe_fixture();
        let gc = boxed_gather();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = boxed(&bc, &dc, &mut pieces, &mut deploys, &mut ev);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::deploy::ACCESS_OP_SET_CODE,
            1234,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );

        let mut stranger = player_at_cell(CX, CZ, &[]);
        stranger.id = 9;
        pick_up(
            &dc,
            &gc,
            &mut pieces,
            &mut deploys,
            &mut stranger,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_OWNER),
            "a locked box cannot be lifted out from under its lock"
        );
        assert_eq!(deploys.len(), 1, "the box is still standing");

        // The hand the lock knows lifts it, empty, and the lock comes up
        // as a second item; the lock record dies with the box rather than
        // haunting the address for the next thing built there.
        let locks_held = crate::craft::inv_count(&p.inv, 7);
        let boxes_held = crate::craft::inv_count(&p.inv, 9);
        pick_up(
            &dc,
            &gc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(deploys.len(), 0);
        assert_eq!(deploys.locks().len(), 0, "the lock record came off with it");
        assert_eq!(crate::craft::inv_count(&p.inv, 7), locks_held + 1);
        assert_eq!(crate::craft::inv_count(&p.inv, 9), boxes_held + 1);
    }

    /// A key lock is locked the moment it is on, answers to its placer,
    /// has no keypad, and comes off as the key lock it went on as.
    #[test]
    fn a_key_lock_shuts_the_door_at_once_and_has_no_keypad() {
        let mut dc = DeployContent::probe_fixture();
        dc.key_lock_item = 7;
        let bc = BuildContent::probe_fixture();
        let gc = GatherContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = doored(&bc, &dc, &mut pieces, &mut deploys, &mut ev);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        let d = deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap();
        assert!(d.has_lock && d.locked, "a key lock is shut on placement");

        let mut stranger = player_at_cell(CX, CZ, &[]);
        stranger.id = 9;
        use_door(
            &dc,
            &mut pieces,
            &mut deploys,
            &mut stranger,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
        );
        assert!(!deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().open);
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut stranger,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::deploy::ACCESS_OP_ENTER,
            1234,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(
            deploys.locks().iter().next().unwrap().grant(stranger.id),
            crate::lock::GRANT_NONE,
            "no code opens a key lock"
        );
        // Nor can its owner turn it into a code lock.
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::deploy::ACCESS_OP_SET_CODE,
            1234,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert!(deploys.locks().iter().next().unwrap().is_key());

        use_door(
            &dc,
            &mut pieces,
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
        );
        assert!(
            deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().open,
            "owner opens"
        );

        let held = crate::craft::inv_count(&p.inv, 7);
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::deploy::ACCESS_OP_TAKE,
            crate::lock::CODE_NONE,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(deploys.locks().len(), 0);
        assert_eq!(crate::craft::inv_count(&p.inv, 7), held + 1);
    }

    /// The guest tier stops at the door verb (`DOORS.md` §2.2, Devblog
    /// 149: open and close, no unlock, no code change, no taking the
    /// lock off) — so a guest must not lift a locked door out of its
    /// frame, which would pocket the lock: `ACCESS_OP_TAKE` wearing the
    /// pickup verb's clothes.
    ///
    /// **Mutant-killer, both directions.** Soften `pick_up`'s check back
    /// to the door-tier `Locks::passes` and the guest's lift lands — the
    /// refusal assertion goes red with the door out of the world and the
    /// lock in the guest's pocket. Harden `use_door`'s check up to
    /// `Locks::passes_full` and the guest's press knocks instead of
    /// swinging — the EV_DOOR assertions go red. The second direction
    /// shipped once, behind a suite that asked only the predicate, which
    /// is why this test drives the verb.
    #[test]
    fn a_guest_works_a_locked_door_and_cannot_pocket_it() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let gc = GatherContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = doored(&bc, &dc, &mut pieces, &mut deploys, &mut ev);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        locked_door(&dc, &mut deploys, &mut p, 1234, &mut ev);
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::deploy::ACCESS_OP_SET_GUEST,
            4321,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );

        let mut guest = player_at_cell(CX, CZ, &[]);
        guest.id = 9;
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut guest,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::deploy::ACCESS_OP_ENTER,
            4321,
            1,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2 & 0xff),
            (crate::world::EV_AUTH, crate::lock::GRANT_GUEST as u32),
            "the fixture minted a guest, not a member"
        );
        // The guest's one verb, driven through the VERB and not the
        // predicate: a `lock_passes` assert here once stayed green while
        // `use_door` itself asked the wrong tier. Open, then close — the
        // grant covers both presses (`DOORS.md` §1 fact 3).
        use_door(
            &dc,
            &mut pieces,
            &mut deploys,
            &mut guest,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2 & 1, last(&ev).3),
            (crate::world::EV_DOOR, 1, guest.id),
            "a GUEST code opens the locked door — the tier's whole verb"
        );
        assert!(
            deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().open,
            "and the leaf actually swung"
        );
        use_door(
            &dc,
            &mut pieces,
            &mut deploys,
            &mut guest,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2 & 1),
            (crate::world::EV_DOOR, 0),
            "and closes it again — open and close alike"
        );
        assert!(!deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().open);

        pick_up(
            &dc,
            &gc,
            &mut pieces,
            &mut deploys,
            &mut guest,
            0,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_OWNER),
            "a guest may work the door and nothing else — lifting it \
             would pocket the lock"
        );
        assert_eq!(deploys.len(), 1, "the door is still hanging");
        assert_eq!(deploys.locks().len(), 1, "the lock is still on it");
        assert_eq!(crate::craft::inv_count(&guest.inv, 4), 0);
        assert_eq!(crate::craft::inv_count(&guest.inv, 7), 0);

        // A hand that entered the MAIN code holds full rights and lifts
        // it — the strengthening is a tier, not an owner check.
        let mut friend = player_at_cell(CX, CZ, &[]);
        friend.id = 11;
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut friend,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::deploy::ACCESS_OP_ENTER,
            1234,
            2,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        pick_up(
            &dc,
            &gc,
            &mut pieces,
            &mut deploys,
            &mut friend,
            0,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(deploys.len(), 0, "a full member lifts it");
        assert_eq!(deploys.locks().len(), 0);
        assert_eq!(crate::craft::inv_count(&friend.inv, 4), 1, "the door");
        assert_eq!(crate::craft::inv_count(&friend.inv, 7), 1, "the lock");
    }

    /// The same wall at the box's plane address — and the boundary the
    /// stronger tier must not have moved: **unlocked stays anyone's**
    /// (demolish v1's landed rule, `DOORS.md` §5).
    #[test]
    fn a_guest_cannot_pocket_a_locked_box_and_unlocked_stays_anyones() {
        let dc = boxed_fixture();
        let bc = BuildContent::probe_fixture();
        let gc = boxed_gather();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = boxed(&bc, &dc, &mut pieces, &mut deploys, &mut ev);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::deploy::ACCESS_OP_SET_CODE,
            1234,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::deploy::ACCESS_OP_SET_GUEST,
            4321,
            0,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );

        let mut guest = player_at_cell(CX, CZ, &[]);
        guest.id = 9;
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut guest,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::deploy::ACCESS_OP_ENTER,
            4321,
            1,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert!(
            deploys.lock_passes(CX, CZ, 0, LOC_PLANE, guest.id),
            "the lid answers the guest"
        );
        pick_up(
            &dc,
            &gc,
            &mut pieces,
            &mut deploys,
            &mut guest,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_OWNER),
            "the guest code opens the lid, never the ground under the box"
        );
        assert_eq!(deploys.len(), 1, "the box is still standing");
        assert_eq!(deploys.locks().len(), 1);

        // The owner unlocks — the shop-front state — and a hand with no
        // grant at all lifts it, box and lock both.
        lock_op(
            &dc,
            &gc,
            &ColIndex::new(),
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::deploy::ACCESS_OP_UNLOCK,
            0,
            2,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        let mut nobody = player_at_cell(CX, CZ, &[]);
        nobody.id = 21;
        pick_up(
            &dc,
            &gc,
            &mut pieces,
            &mut deploys,
            &mut nobody,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            &mut ev,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(
            deploys.len(),
            0,
            "an unlocked box is anyone's, lifting included"
        );
        assert_eq!(deploys.locks().len(), 0);
        assert_eq!(crate::craft::inv_count(&nobody.inv, 9), 1, "the box");
        assert_eq!(crate::craft::inv_count(&nobody.inv, 7), 1, "the lock");
    }

    /// Upkeep/decay v1: a half-stocked hearth does half the job, and an
    /// unpaid piece rots at its own material's rate.
    #[test]
    fn upkeep_is_charged_per_material_and_decay_follows_the_grade() {
        let dc = hourly();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 250), (1, 250), (2, 2)]);

        // Two pieces at the same cell: the foundation (row 0, item 0 =
        // "wood") and a floor one storey up (row 2, item 1 = "stone" in
        // the build fixture). One hearth covering both.
        founded_graded(&bc, &mut pieces, &mut p, CX, CZ);
        crate::build::place(
            SEED,
            hv(),
            &bc,
            &deploys,
            &mut pieces,
            &mut p,
            0,
            1,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            false,
            0,
            &mut ev,
        );
        crate::build::place(
            SEED,
            hv(),
            &bc,
            &deploys,
            &mut pieces,
            &mut p,
            0,
            2,
            CX,
            CZ,
            1,
            LOC_PLANE,
            false,
            0,
            &mut ev,
        );
        // Commit both to stone. The foundation is already there
        // (`founded_graded`, row 5, item 0); the wall and the floor climb
        // to rows 4 and 6, which are priced in item 1. That split — one
        // graded material stocked, one not — is what this test is about,
        // and since twig v0 it cannot be told with scaffold on either
        // side: twig is never charged, so it would rot under any stock at
        // all and prove nothing about the per-row rule.
        for (level, loc) in [(0u8, LOC_EDGE_XLO), (1u8, LOC_PLANE)] {
            crate::build::upgrade(
                &bc,
                &deploys,
                &mut pieces,
                &mut p,
                CX,
                CZ,
                level,
                loc,
                crate::build::MAT_STONE,
                &mut ev,
            );
        }
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(deploys.hearths().len(), 1);

        // Stock material row 0 only. Under the OLD rule this hearth paid
        // for nothing, because no piece's whole charge was covered.
        deploys.hearths_mut()[0].stock[0] = 100_000;
        deploys.hearths_mut()[0].stock[1] = 0;

        let hp_before: Vec<u16> = pieces.entries().iter().map(|r| r.hp).collect();
        let rows: Vec<u8> = pieces.entries().iter().map(|r| r.row).collect();
        let mut cursor_p = 0u32;
        let mut cursor_d = 0u32;
        let mut budget = 64usize;
        upkeep_sweep(
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            UPKEEP_PERIOD_TICKS,
            &mut cursor_p,
            &mut cursor_d,
            &mut budget,
            &mut ev,
        );
        let hp_after: Vec<u16> = pieces.entries().iter().map(|r| r.hp).collect();

        // At least one piece was paid for and at least one was not: that
        // pair is the whole feature, and asserting "some rotted, some did
        // not" is what a single flat rate could never produce from one
        // half-stocked hearth.
        let intact = hp_before
            .iter()
            .zip(&hp_after)
            .filter(|(a, b)| a == b)
            .count();
        let rotted = hp_before.len() - intact;
        assert!(
            intact > 0 && rotted > 0,
            "a hearth stocked with one material must protect the parts made \
             of it and no others — got {intact} intact, {rotted} rotted"
        );
        assert!(
            deploys.hearths()[0].stock[0] < 100_000,
            "and it must actually have spent the material it had"
        );

        // The ladder: the fixture prices twig 100 / wood 34 / stone 20 /
        // metal 13, so a wooden piece loses more of its max hp per period
        // than a stone one. Read off the content rather than typed, so a
        // re-price moves the assertion with it.
        let twig =
            crate::upkeep::decay_step(100, piece_decay_pct(&dc, crate::build::MAT_TWIG), 100);
        let wood =
            crate::upkeep::decay_step(100, piece_decay_pct(&dc, crate::build::MAT_WOOD), 100);
        let stone =
            crate::upkeep::decay_step(100, piece_decay_pct(&dc, crate::build::MAT_STONE), 100);
        let metal =
            crate::upkeep::decay_step(100, piece_decay_pct(&dc, crate::build::MAT_METAL), 100);
        assert!(
            twig > wood && wood > stone && stone > metal,
            "the tougher the grade the slower it rots ({twig}/{wood}/{stone}/{metal})"
        );
        assert_eq!(twig, 100, "a scaffold is gone in one period, not two");
        let _ = rows;
    }

    /// Content that prices no ladder plays the game it played before.
    #[test]
    fn an_unpriced_ladder_falls_back_to_the_flat_rate() {
        let mut dc = DeployContent::probe_fixture();
        dc.decay_pct = [0; DECAY_MATERIALS];
        for m in [
            crate::build::MAT_WOOD,
            crate::build::MAT_STONE,
            crate::build::MAT_METAL,
        ] {
            assert_eq!(
                piece_decay_pct(&dc, m),
                DECAY_PCT_PER_PERIOD,
                "a new table may add a rule, never silently change one"
            );
        }
        // ...and a rate that would round to nothing still subtracts.
        assert_eq!(
            crate::upkeep::decay_step(50, 1, 100),
            1,
            "a decay that never subtracts is off"
        );
        // ...and an inside rate of zero is the content saying nothing, so
        // the full rate answers rather than immortality.
        dc.inside_decay_pct = 0;
        assert_eq!(crate::upkeep::scale(&dc, true), 100);
    }

    /// A hearth with a crew is a base two people can build in — the whole
    /// of hearth crew v1, and the thing `foreign_claim` could not say
    /// before it (`reference/BUILDING.md` §9.1).
    #[test]
    fn a_hearth_answers_to_its_crew_and_not_to_one_id() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut owner = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (2, 2), (3, 2)]);
        founded(&bc, &mut pieces, &mut owner, CX, CZ);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut owner,
            0,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(deploys.hearths().len(), 1, "the hearth stands");
        assert_eq!(
            deploys.hearths()[0].crew.members(),
            &[owner.id],
            "placing it joins its crew — there is no separate authorize step"
        );

        // A stranger in reach is refused by the claim, exactly as before.
        let mut friend = player_at_cell(CX, CZ, &[]);
        friend.id = 9;
        let (ax, az) = cell_center(CX, CZ);
        assert!(
            deploys.foreign_claim(ax, az, friend.id),
            "an outsider is outside"
        );
        assert!(!deploys.foreign_claim(ax, az, owner.id));

        // ...and may not join a crewed hearth on their own say-so. This
        // is the check that keeps a claim a claim.
        crew_op(
            &mut deploys,
            &friend,
            CX,
            CZ,
            0,
            ACCESS_OP_CREW_JOIN,
            &mut ev,
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_OWNER),
            "a stranger cannot authorize themselves into somebody's base"
        );
        assert!(deploys.foreign_claim(ax, az, friend.id));
    }

    /// A ladder goes up in a stranger's claim and comes away from it in a
    /// stranger's hand; a bench beside it does neither.
    #[test]
    fn a_ladder_answers_to_no_claim() {
        let mut dc = DeployContent::probe_fixture();
        let ladder = dc.def_count;
        dc.defs[ladder as usize] = DeployDef {
            arch: ARCH_LADDER,
            ..dc.defs[1]
        };
        dc.def_count += 1;
        let (bc, gc) = (
            BuildContent::probe_fixture(),
            GatherContent::probe_fixture(),
        );
        let (mut pieces, mut deploys) = (Pieces::new(), Deploys::new());
        let mut ev = EventQueue::default();
        let mut owner = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (2, 2), (3, 2)]);
        founded(&bc, &mut pieces, &mut owner, CX, CZ);
        let mut place = |pieces: &mut Pieces, deploys: &mut Deploys, p: &mut Player, row, cz| {
            place_deploy(
                SEED,
                hv(),
                &dc,
                &bc,
                pieces,
                deploys,
                p,
                0,
                row,
                CX,
                cz,
                0,
                LOC_PLANE,
                crate::footprint::Pose::CENTRE,
                &mut ev,
            );
            (last(&ev).0, last(&ev).2)
        };
        place(&mut pieces, &mut deploys, &mut owner, 0, CZ);
        assert_eq!(deploys.hearths().len(), 1);
        let mut raider = player_at_cell(CX, CZ - 1, &[(3, 2)]);
        raider.id = 9;
        assert_eq!(
            place(&mut pieces, &mut deploys, &mut raider, 1, CZ - 1),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_CLAIM)
        );
        place(&mut pieces, &mut deploys, &mut raider, ladder, CZ - 1);
        assert_eq!(deploys.len(), 2, "the raider's ladder stands");
        assert!(pieces.cols().has_ladders());

        // The owner's own ladder, in the raider's hand.
        let mut spill = [ItemStack::EMPTY; INV_SLOTS];
        let mut lift = |p: &mut Player, cz, deploys: &mut Deploys, pieces: &mut Pieces| {
            pick_up(
                &dc, &gc, pieces, deploys, p, 0, CX, cz, 0, LOC_PLANE, &mut ev, &mut spill,
            );
        };
        deploys.entries[1].owner = owner.id;
        lift(&mut raider, CZ - 1, &mut deploys, &mut pieces);
        assert_eq!(deploys.len(), 1);
        assert!(!pieces.cols().has_ladders());
        lift(&mut raider, CZ, &mut deploys, &mut pieces);
        assert_eq!(deploys.len(), 1, "a hearth is not a ladder");
        assert_eq!(
            (last(&ev).0, last(&ev).2),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_CLAIM)
        );
    }

    /// The three crew ops, their refusals, and the one grant event.
    #[test]
    fn the_crew_ops_join_leave_and_clear() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut owner = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (2, 2), (3, 2)]);
        founded(&bc, &mut pieces, &mut owner, CX, CZ);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut owner,
            0,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        let (ax, az) = cell_center(CX, CZ);

        // The owner leaves. Nothing gates a leave — a refusal there would
        // tell a stranger whether they were on the list.
        crew_op(
            &mut deploys,
            &owner,
            CX,
            CZ,
            0,
            ACCESS_OP_CREW_LEAVE,
            &mut ev,
        );
        assert!(deploys.hearths()[0].crew.is_empty());
        assert_eq!(
            (last(&ev).0, last(&ev).2 & 0xff),
            (crate::world::EV_AUTH, crate::lock::GRANT_NONE as u32),
            "leaving announces the sender's own standing, absolute"
        );
        assert!(
            deploys.foreign_claim(ax, az, owner.id),
            "and off the crew, even the placer is outside their own claim"
        );

        // An empty crew is anyone's — the same rule a bare door keeps.
        let mut friend = player_at_cell(CX, CZ, &[]);
        friend.id = 9;
        crew_op(
            &mut deploys,
            &friend,
            CX,
            CZ,
            0,
            ACCESS_OP_CREW_JOIN,
            &mut ev,
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2 & 0xff, last(&ev).3),
            (
                crate::world::EV_AUTH,
                crate::lock::GRANT_FULL as u32,
                friend.id
            ),
            "the grant is the sender's own fact"
        );
        assert!(!deploys.foreign_claim(ax, az, friend.id));

        // Now crewed, the owner is the outsider and must be let back in by
        // somebody who is on it. Joining twice is not a bug.
        crew_op(
            &mut deploys,
            &owner,
            CX,
            CZ,
            0,
            ACCESS_OP_CREW_JOIN,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_OWNER);
        deploys.hearths_mut()[0].crew.add(owner.id);
        crew_op(
            &mut deploys,
            &owner,
            CX,
            CZ,
            0,
            ACCESS_OP_CREW_JOIN,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_AUTH, "a double press is fine");
        assert_eq!(deploys.hearths()[0].crew.len(), 2);

        // Clear takes it back to the clearer alone, in one step — never
        // through an empty crew, which anyone could have joined.
        crew_op(
            &mut deploys,
            &owner,
            CX,
            CZ,
            0,
            ACCESS_OP_CREW_CLEAR,
            &mut ev,
        );
        assert_eq!(deploys.hearths()[0].crew.members(), &[owner.id]);
        assert!(
            deploys.foreign_claim(ax, az, friend.id),
            "the friend is out"
        );

        // The two shape refusals: no hearth there, and out of reach.
        crew_op(
            &mut deploys,
            &owner,
            CX + 3,
            CZ,
            0,
            ACCESS_OP_CREW_JOIN,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_HEARTH, "no hearth at that address");
        let far = player_at_cell(CX + 7, CZ, &[]);
        crew_op(&mut deploys, &far, CX, CZ, 0, ACCESS_OP_CREW_JOIN, &mut ev);
        assert_eq!(last(&ev).2, REFUSE_D_REACH, "a crew op has the build reach");
        assert_eq!(deploys.hearths()[0].crew.len(), 1);
    }

    /// Hearth lock v0, whole: a crewed hearth refuses a stranger bare, and
    /// a code lock bolted to it is how a crew **invites** one — the right
    /// code at the hearth's keypad is crew standing in one press, a guest
    /// code is nothing here, clearing the crew leaves the lock's list
    /// standing, and a new code is what forgets a hand. Before this there
    /// was no verb at all that put a second player on a live crew; the
    /// crew test above reaches for `hearths_mut()` to do it.
    #[test]
    fn a_code_at_the_hearths_lock_is_how_a_crew_invites_a_hand() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let gc = GatherContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut owner = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (2, 2), (7, 1)]);
        founded(&bc, &mut pieces, &mut owner, CX, CZ);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut owner,
            0,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        let (ax, az) = cell_center(CX, CZ);
        let mut friend = player_at_cell(CX, CZ, &[]);
        friend.id = 9;
        let mut guest = player_at_cell(CX, CZ, &[]);
        guest.id = 11;
        let crew = |d: &Deploys| d.hearths()[0].crew.members().to_vec();
        let join = |d: &mut Deploys, p: &Player, ev: &mut EventQueue| {
            crew_op(d, p, CX, CZ, 0, ACCESS_OP_CREW_JOIN, ev);
        };
        let pad = |d: &mut Deploys, p: &mut Player, op: u8, code: u16, ev: &mut EventQueue| {
            lock_op(
                &dc,
                &gc,
                &ColIndex::new(),
                d,
                p,
                CX,
                CZ,
                0,
                LOC_PLANE,
                op,
                code,
                0,
                ev,
                &mut [ItemStack::default(); INV_SLOTS],
            );
        };

        // Bare and crewed: the stranger bounces, exactly as before.
        join(&mut deploys, &friend, &mut ev);
        assert_eq!(
            last(&ev).2,
            REFUSE_D_OWNER,
            "a bare crewed hearth is closed"
        );

        // Bolt the lock on — a hearth is `lockable` now — and arm it.
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut owner,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(deploys.locks().len(), 1, "the lock bolted onto the hearth");
        assert!(deploys.find(CX, CZ, 0, LOC_PLANE).unwrap().has_lock);
        pad(&mut deploys, &mut owner, ACCESS_OP_SET_CODE, 1234, &mut ev);
        pad(&mut deploys, &mut owner, ACCESS_OP_SET_GUEST, 5555, &mut ev);

        // A wrong code is the door's wrong code: a shock and no standing.
        pad(&mut deploys, &mut friend, ACCESS_OP_ENTER, 4321, &mut ev);
        assert_eq!(last(&ev).2, REFUSE_D_CODE);
        assert_eq!(crew(&deploys), vec![owner.id]);

        // The right one is the invitation, in one press.
        pad(&mut deploys, &mut friend, ACCESS_OP_ENTER, 1234, &mut ev);
        assert_eq!(
            (last(&ev).0, last(&ev).2 & 0xff, last(&ev).3),
            (
                crate::world::EV_AUTH,
                crate::lock::GRANT_FULL as u32,
                friend.id
            ),
            "one EV_AUTH carries both the lock's grant and the crew standing"
        );
        assert_eq!(crew(&deploys), vec![owner.id, friend.id]);
        assert!(
            !crate::claim::foreign_claim(&pieces, &deploys, ax, az, friend.id),
            "and crew standing is what the claim asks"
        );

        // A guest code opens nothing here: remembered, never crewed.
        pad(&mut deploys, &mut guest, ACCESS_OP_ENTER, 5555, &mut ev);
        assert_eq!(last(&ev).2 & 0xff, crate::lock::GRANT_GUEST as u32);
        join(&mut deploys, &guest, &mut ev);
        assert_eq!(last(&ev).2, REFUSE_D_OWNER, "a guest is not an invitee");
        assert!(!crew(&deploys).contains(&guest.id));

        // Clearing the crew leaves the lock's list standing, so the friend
        // walks back in on the crew's own join — no code needed.
        crew_op(
            &mut deploys,
            &owner,
            CX,
            CZ,
            0,
            ACCESS_OP_CREW_CLEAR,
            &mut ev,
        );
        assert_eq!(crew(&deploys), vec![owner.id]);
        join(&mut deploys, &friend, &mut ev);
        assert_eq!(crew(&deploys), vec![owner.id, friend.id]);

        // A new code is what forgets them: clear, re-key, and they bounce.
        crew_op(
            &mut deploys,
            &owner,
            CX,
            CZ,
            0,
            ACCESS_OP_CREW_CLEAR,
            &mut ev,
        );
        pad(&mut deploys, &mut owner, ACCESS_OP_SET_CODE, 2468, &mut ev);
        join(&mut deploys, &friend, &mut ev);
        assert_eq!(last(&ev).2, REFUSE_D_OWNER, "the re-keyed lock forgot them");
        assert_eq!(crew(&deploys), vec![owner.id]);

        // The last member leaving does not open a locked hearth: an empty
        // crew behind a lock is still the lock's, not anyone's.
        crew_op(
            &mut deploys,
            &owner,
            CX,
            CZ,
            0,
            ACCESS_OP_CREW_LEAVE,
            &mut ev,
        );
        assert!(deploys.hearths()[0].crew.is_empty());
        join(&mut deploys, &guest, &mut ev);
        assert_eq!(
            last(&ev).2,
            REFUSE_D_OWNER,
            "an emptied crew opened a locked hearth to a stranger"
        );
        assert!(crew(&deploys).is_empty());
        // Its lock still remembers the owner, who walks back in.
        join(&mut deploys, &owner, &mut ev);
        assert_eq!(crew(&deploys), vec![owner.id]);

        // And the lock dies with the hearth it is bolted to.
        let di = deploys.find_index(CX, CZ, 0, LOC_PLANE).unwrap();
        drop_deploy(&dc, &mut pieces, &mut deploys, di, &mut ev);
        assert!(deploys.locks().is_empty(), "no lock outlives its hearth");
    }

    /// Upkeep v2's inside rule through the sweep: with no hearth anywhere
    /// both pieces go unpaid, and the one with a floor over it rots at the
    /// content's inside rate — a tenth — while the roof takes the ladder's
    /// full step. A lapsed base comes down from the top.
    #[test]
    fn an_unpaid_piece_under_a_roof_rots_at_the_inside_rate() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        pieces.insert_for_test(CX, CZ, 0, LOC_PLANE, GRADED_FOUNDATION as u8, &bc);
        pieces.insert_for_test(CX, CZ, 1, LOC_PLANE, 6, &bc);
        sweep_once(&dc, &bc, &mut pieces, &mut deploys, UPKEEP_PERIOD_TICKS + 1);
        let full = bc.pieces[GRADED_FOUNDATION].hp;
        let step = full as u32 * piece_decay_pct(&dc, crate::build::MAT_STONE) / 100;
        assert_eq!(
            pieces.find(CX, CZ, 1, LOC_PLANE).unwrap().hp as u32,
            bc.pieces[6].hp as u32 - step,
            "the roof has nothing over it and takes the full step"
        );
        assert_eq!(
            pieces.find(CX, CZ, 0, LOC_PLANE).unwrap().hp as u32,
            full as u32 - step * dc.inside_decay_pct as u32 / 100,
            "the floor under it takes the inside fraction"
        );
    }

    /// Grief protection, whole (upkeep v2, Devblog 198): a stocked hearth
    /// broken by a raid buys each graded piece of the building it stood in
    /// the periods its stock of that piece's material covered, capped, and
    /// nothing for a piece the building does not reach.
    #[test]
    fn a_destroyed_stocked_hearth_buys_its_base_time_per_material() {
        let dc = hourly();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (2, 1)]);
        founded_graded(&bc, &mut pieces, &mut p, CX, CZ);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        // Two more graded pieces of one building — a stone foundation
        // (item 0) and a stone floor (item 1) — and one detached.
        pieces.insert_for_test(CX + 1, CZ, 0, LOC_PLANE, GRADED_FOUNDATION as u8, &bc);
        pieces.insert_for_test(CX + 2, CZ, 0, LOC_PLANE, 6, &bc);
        pieces.insert_for_test(CX + 10, CZ, 0, LOC_PLANE, GRADED_FOUNDATION as u8, &bc);
        // At `hourly`'s rent each row charges its whole cost a period:
        // item 0's bill is 2 × 5, item 1's is 4. Fifty of item 0 covers five
        // periods; four of item 1 covers one.
        deploys.hearths_mut()[0].stock = [50, 4, 0, 0];

        let h0: u16 = 3;
        let di = deploys.find_index(CX, CZ, 0, LOC_PLANE).unwrap();
        assert!(damage_deploy(
            &dc,
            &mut pieces,
            &mut deploys,
            di,
            u16::MAX,
            &mut ev
        ));
        assert!(deploys.hearths().is_empty(), "the raid took the hearth");
        grieve(
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            h0 as u64 * UPKEEP_PERIOD_TICKS + 5,
        );

        let uh = |p: &Pieces, cx: u16| p.find(cx, CZ, 0, LOC_PLANE).unwrap().uh;
        assert_eq!(uh(&pieces, CX), h0 + 5, "stone on item 0: five periods");
        assert_eq!(uh(&pieces, CX + 1), h0 + 5);
        assert_eq!(uh(&pieces, CX + 2), h0 + 1, "the floor on item 1: one");
        assert_eq!(uh(&pieces, CX + 10), 0, "not the building, not protected");

        // Two periods on, the floor's time is spent and it rots; the
        // foundations are still paid for by a hearth that no longer exists.
        sweep_once(
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            (h0 as u64 + 2) * UPKEEP_PERIOD_TICKS + 1,
        );
        let hp = |p: &Pieces, cx: u16| p.find(cx, CZ, 0, LOC_PLANE).unwrap().hp;
        assert_eq!(hp(&pieces, CX), bc.pieces[GRADED_FOUNDATION].hp);
        assert!(
            hp(&pieces, CX + 2) < bc.pieces[6].hp,
            "the floor's receipt ran out"
        );

        // The cap, and `max` rather than `+`: a vast stock buys the cap
        // from now, and a second receipt never stacks past it.
        deploys.grief[0] = GriefRec {
            cx: CX,
            cz: CZ,
            stock: [u32::MAX, u32::MAX, 0, 0],
        };
        for _ in 0..2 {
            deploys.grief_len = 1;
            grieve(
                &dc,
                &bc,
                &mut pieces,
                &mut deploys,
                h0 as u64 * UPKEEP_PERIOD_TICKS,
            );
        }
        assert_eq!(uh(&pieces, CX + 1), h0 + dc.grief_periods);
        assert_eq!(deploys.grief_len, 0, "the park drains every time");
    }

    /// An empty hearth parks nothing — which is also why a pickup, refused
    /// on a stocked one, can never buy a base time.
    #[test]
    fn an_empty_hearth_buys_nothing() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (2, 1)]);
        founded_graded(&bc, &mut pieces, &mut p, CX, CZ);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        let di = deploys.find_index(CX, CZ, 0, LOC_PLANE).unwrap();
        damage_deploy(&dc, &mut pieces, &mut deploys, di, u16::MAX, &mut ev);
        assert_eq!(deploys.grief_len, 0);
        grieve(&dc, &bc, &mut pieces, &mut deploys, 3 * UPKEEP_PERIOD_TICKS);
        assert_eq!(pieces.find(CX, CZ, 0, LOC_PLANE).unwrap().uh, 0);
    }

    /// A crew is what lets a second pair of hands build in the base, and
    /// this is that sentence as the three verbs it actually gates.
    #[test]
    fn a_crewmate_may_build_upgrade_and_deploy_inside_the_claim() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut owner = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (2, 2), (3, 2)]);
        founded(&bc, &mut pieces, &mut owner, CX, CZ);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut owner,
            0,
            0,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );

        let mut friend = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (3, 2)]);
        friend.id = 9;
        // Outside the crew: the wall refuses.
        crate::build::place(
            SEED,
            hv(),
            &bc,
            &deploys,
            &mut pieces,
            &mut friend,
            0,
            1,
            CX,
            CZ,
            0,
            LOC_EDGE_ZLO,
            false,
            0,
            &mut ev,
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2),
            (crate::world::EV_BUILD_REFUSED, crate::build::REFUSE_B_CLAIM)
        );

        // On it: the same wall lands.
        deploys.hearths_mut()[0].crew.add(friend.id);
        crate::build::place(
            SEED,
            hv(),
            &bc,
            &deploys,
            &mut pieces,
            &mut friend,
            0,
            1,
            CX,
            CZ,
            0,
            LOC_EDGE_ZLO,
            false,
            0,
            &mut ev,
        );
        assert_eq!(
            last(&ev).0,
            crate::world::EV_PIECE_PLACED,
            "a crewmate builds in the base"
        );
        // ...and the deploy verb gates on the same predicate. Asserted as
        // "the claim stopped being the reason" rather than as a landing,
        // because a landing would also be asserting this fixture's
        // terrain and support, which are not what a crew changes.
        let mut outsider = player_at_cell(CX, CZ, &[(3, 2)]);
        outsider.id = 11;
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut outsider,
            0,
            1,
            CX,
            CZ,
            1,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(
            (last(&ev).0, last(&ev).2),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_CLAIM),
            "an outsider's deploy is refused BY THE CLAIM"
        );
        deploys.hearths_mut()[0].crew.add(outsider.id);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut outsider,
            0,
            1,
            CX,
            CZ,
            1,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_ne!(
            last(&ev).2,
            REFUSE_D_CLAIM,
            "and on the crew the claim is no longer what refuses it"
        );
    }

    /// A lock dies with the door it is bolted to — the one removal path.
    #[test]
    fn a_removed_door_takes_its_lock_with_it() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = doored(&bc, &dc, &mut pieces, &mut deploys, &mut ev);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        locked_door(&dc, &mut deploys, &mut p, 1234, &mut ev);
        assert_eq!(deploys.locks().len(), 1);

        let di = deploys
            .find_index(CX, CZ, 0, LOC_EDGE_XLO)
            .expect("the door");
        drop_deploy(&dc, &mut pieces, &mut deploys, di, &mut ev);
        assert_eq!(
            deploys.locks().len(),
            0,
            "a lock left at a dead address would refuse the next door built there"
        );
    }

    #[test]
    fn use_refusals_name_no_door_and_reach() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();

        // Nothing at the address.
        let mut p = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (3, 1), (4, 2)]);
        use_door(
            &dc,
            &mut pieces,
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_DOOR);

        // A deployable that is not a door (the any-class workbench).
        founded(&bc, &mut pieces, &mut p, CX, CZ);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            1,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);
        use_door(
            &dc,
            &mut pieces,
            &mut deploys,
            &mut p,
            CX,
            CZ,
            0,
            LOC_PLANE,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_DOOR, "a workbench is not a door");

        // A real door, toggled from 20 m away: reach refusal, state kept.
        crate::build::place(
            SEED,
            hv(),
            &bc,
            &deploys,
            &mut pieces,
            &mut p,
            0,
            3,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            false,
            0,
            &mut ev,
        );
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            2,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);
        let mut far = player_at_cell(CX + 7, CZ, &[]);
        use_door(
            &dc,
            &mut pieces,
            &mut deploys,
            &mut far,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            &mut ev,
        );
        assert_eq!(last(&ev).2, REFUSE_D_REACH);
        assert!(!deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().open);
        assert_eq!(pieces.cols().get(CX, CZ).shut_xlo, 1);
    }

    #[test]
    fn doorway_decay_takes_the_door_and_unseals() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        doored(&bc, &dc, &mut pieces, &mut deploys, &mut ev);
        assert_eq!(pieces.cols().get(CX, CZ).shut_xlo, 1);

        // No hearth anywhere: everything decays away within 20 periods.
        let mut pc = 0u32;
        let mut dcur = 0u32;
        for hour in 1..=20u64 {
            upkeep_sweep(
                &dc,
                &bc,
                &mut pieces,
                &mut deploys,
                hour * UPKEEP_PERIOD_TICKS + 1,
                &mut pc,
                &mut dcur,
                &mut tick_budget(),
                &mut ev,
            );
            if pieces.is_empty() && deploys.is_empty() {
                break;
            }
        }
        assert!(pieces.is_empty(), "unpaid pieces never decayed away");
        assert!(
            deploys.is_empty(),
            "the door must go with (or before) its doorway"
        );
        let m = pieces.cols().get(CX, CZ);
        assert_eq!(
            (m.doors_xlo, m.shut_xlo),
            (0, 0),
            "a decayed doorway leaves no door collision behind"
        );
    }

    /// The box store's cap, and its stated overflow policy: **refuse**
    /// (wall 4). Written against the private `len` rather than by placing
    /// two hundred and fifty-six boxes, because the thing under test is
    /// the guard and not the terrain generator's supply of flat cells.
    ///
    /// The refusal has to land *before* the deploy record is inserted, or
    /// a full box store would leave a standing box with nowhere to keep
    /// what you put in it — a container that silently eats items, which is
    /// the one failure mode worse than refusing to place.
    #[test]
    fn a_full_box_store_refuses_the_placement_and_places_nothing() {
        let mut dc = DeployContent::probe_fixture();
        dc.defs[4] = DeployDef {
            arch: ARCH_BOX,
            placement: PLACE_FOUNDATION,
            hp: 100,
            item: 6,
            ..DeployDef::INERT
        };
        dc.def_count = 5;
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 9), (6, 4)]);
        founded(&bc, &mut pieces, &mut p, CX, CZ);

        deploys.boxes.len = MAX_BOXES;
        let deploys_before = deploys.len();
        let held = crate::craft::inv_count(&p.inv, 6);
        ev.clear();
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            4,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_REFUSED);
        assert_eq!(last(&ev).2, REFUSE_D_FULL, "a full box store refuses");
        assert_eq!(
            deploys.len(),
            deploys_before,
            "a refused box must not leave a deploy record standing"
        );
        assert_eq!(
            crate::craft::inv_count(&p.inv, 6),
            held,
            "a refused placement must not spend the item"
        );

        // One slot back and the same placement succeeds — a guard that
        // refused unconditionally would pass every assert above.
        deploys.boxes.len = MAX_BOXES - 1;
        ev.clear();
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            4,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);
        assert_eq!(
            deploys.boxes.len, MAX_BOXES,
            "the record took the last slot"
        );
    }

    /// **The 129th water catcher refuses** (`MAX_CATCHERS`): each catcher's
    /// watering scan walks the boxes and the ground plants, so their number
    /// is capped on its own, below the box store's. Written against the
    /// private store like the box cap above; the 128 standing catchers are
    /// oven rows, which is what the guard counts.
    #[test]
    fn the_129th_catcher_refuses_and_the_128th_places() {
        use crate::limits::MAX_CATCHERS;
        let mut dc = DeployContent::probe_fixture();
        dc.defs[4] = DeployDef {
            arch: ARCH_CATCHER,
            placement: PLACE_FOUNDATION,
            hp: 150,
            item: 6,
            ..DeployDef::INERT
        };
        dc.def_count = 5;
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 9), (6, 4)]);
        founded(&bc, &mut pieces, &mut p, CX, CZ);
        let place =
            |deploys: &mut Deploys, pieces: &mut Pieces, p: &mut Player, ev: &mut EventQueue| {
                ev.clear();
                place_deploy(
                    SEED,
                    hv(),
                    &dc,
                    &bc,
                    pieces,
                    deploys,
                    p,
                    0,
                    4,
                    CX,
                    CZ,
                    0,
                    LOC_PLANE,
                    crate::footprint::Pose::CENTRE,
                    ev,
                );
            };

        deploys.boxes.len = MAX_CATCHERS;
        for o in deploys.boxes.ovens[..MAX_CATCHERS].iter_mut() {
            o.arch = ARCH_CATCHER;
        }
        let before = deploys.len();
        place(&mut deploys, &mut pieces, &mut p, &mut ev);
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_REFUSED);
        assert_eq!(last(&ev).2, REFUSE_D_FULL, "the 129th catcher refuses");
        assert_eq!(deploys.len(), before, "and leaves no record standing");
        assert_eq!(crate::craft::inv_count(&p.inv, 6), 4, "nor spends the item");

        // One catcher fewer (a box in its row) and the same placement goes.
        deploys.boxes.ovens[0].arch = ARCH_BOX;
        place(&mut deploys, &mut pieces, &mut p, &mut ev);
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);
        assert_eq!(
            deploys
                .oven_states()
                .iter()
                .filter(|o| o.arch == ARCH_CATCHER)
                .count(),
            MAX_CATCHERS
        );
    }

    /// **A raider's own hearth does not open a key lock** (exploit sweep 2,
    /// base-life#0). A key lock opens for its owner's crew, and the claim a
    /// raider's hearth on a foundation beside a hearthless base casts over
    /// it — two cells off, then joined edge to edge — is not that crew. The
    /// owner's own hearth with a teammate on it opens it for the teammate,
    /// even with the raider's hearth still reaching the door.
    #[test]
    fn a_raiders_own_hearth_beside_a_hearthless_base_opens_none_of_its_key_locks() {
        let mut dc = DeployContent::probe_fixture();
        dc.key_lock_item = 7;
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = doored(&bc, &dc, &mut pieces, &mut deploys, &mut ev);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert!(deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().locked);

        const RAIDER: u32 = 9;
        const MATE: u32 = 11;
        let press = |deploys: &mut Deploys, pieces: &mut Pieces, id: u32| {
            let mut who = player_at_cell(CX, CZ, &[]);
            who.id = id;
            let mut ev = EventQueue::default();
            use_door(
                &dc,
                pieces,
                deploys,
                &mut who,
                CX,
                CZ,
                0,
                LOC_EDGE_XLO,
                &mut ev,
            );
            let open = deploys.find(CX, CZ, 0, LOC_EDGE_XLO).unwrap().open;
            if open {
                // Shut it again for the next press.
                let mut owner = player_at_cell(CX, CZ, &[]);
                use_door(
                    &dc,
                    pieces,
                    deploys,
                    &mut owner,
                    CX,
                    CZ,
                    0,
                    LOC_EDGE_XLO,
                    &mut ev,
                );
            }
            open
        };

        // The raider's foundation two cells off the base, a hearth on it.
        pieces.insert_for_test(CX - 3, CZ, 0, LOC_PLANE, 0, &bc);
        deploys.push_hearth_for_test(CX - 3, CZ, 0, RAIDER);
        let (x, z) = deploys
            .find(CX, CZ, 0, LOC_EDGE_XLO)
            .unwrap()
            .place_xz(pieces.cols());
        assert!(
            crate::claim::any_claim(&pieces, &deploys, x, z)
                && !crate::claim::foreign_claim(&pieces, &deploys, x, z, RAIDER),
            "the fixture no longer puts the door inside the raider's own claim"
        );
        assert!(
            !press(&mut deploys, &mut pieces, RAIDER),
            "the raider's hearth opened the key lock"
        );
        // Joined edge to edge: the base is now on the raider's component.
        pieces.insert_for_test(CX - 2, CZ, 0, LOC_PLANE, 0, &bc);
        pieces.insert_for_test(CX - 1, CZ, 0, LOC_PLANE, 0, &bc);
        assert!(
            !press(&mut deploys, &mut pieces, RAIDER),
            "joined to the base, it still did"
        );

        // The owner's own hearth, a teammate on its crew: the teammate
        // opens it, the raider's claim over the same door notwithstanding;
        // the raider still does not.
        deploys.push_hearth_for_test(CX, CZ, 0, 7);
        let h = deploys.hearths().len() - 1;
        let _ = deploys.hearths_mut()[h].crew.add(MATE);
        assert!(
            press(&mut deploys, &mut pieces, MATE),
            "the owner's crew is shut out of the owner's door"
        );
        assert!(!press(&mut deploys, &mut pieces, RAIDER));
        assert!(!press(&mut deploys, &mut pieces, 13), "a stranger");
    }

    /// **A hand's turret and key lock answer to the crews that hand is on**
    /// (review 5, claims#0; Rust's per-turret, per-lock authorisation). The
    /// owner and a member on the base's hearth, the owner's turret spot and
    /// key lock in its claim: the member is spared and let through. The
    /// owner leaves, and the member is neither while the owner still is.
    /// The member clears the hearth and gains nothing of the owner's — the
    /// old rule's takeover. The owner rejoins through the hearth's code
    /// lock, and the member has both back.
    #[test]
    fn a_hands_turret_and_key_lock_follow_the_crews_it_is_on() {
        let mut dc = DeployContent::probe_fixture();
        dc.key_lock_item = 7;
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut owner = doored(&bc, &dc, &mut pieces, &mut deploys, &mut ev);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut owner,
            0,
            5,
            CX,
            CZ,
            0,
            LOC_EDGE_XLO,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert!(deploys
            .locks
            .find(CX, CZ, 0, LOC_EDGE_XLO)
            .unwrap()
            .is_key());

        const MATE: u32 = 11;
        const STRANGER: u32 = 13;
        let mut mate = player_at_cell(CX, CZ, &[]);
        mate.id = MATE;
        deploys.push_hearth_for_test(CX, CZ, 0, owner.id);
        let _ = deploys.hearths_mut()[0].crew.add(MATE);
        // The hearth's code lock, bolted on by the owner: it remembers them.
        assert!(deploys
            .locks
            .insert(crate::lock::LockRec::fresh(CX, CZ, 0, LOC_PLANE, owner.id)));
        let oid = owner.id;
        let (x, z) = deploys
            .find(CX, CZ, 0, LOC_EDGE_XLO)
            .unwrap()
            .place_xz(pieces.cols());
        let spared = |d: &Deploys, id| crate::turret::spares(&pieces, d, oid, x, z, id);
        let passes = |d: &Deploys, id| {
            d.lock_passes(CX, CZ, 0, LOC_EDGE_XLO, id)
                || key_crew_passes(&pieces, d, CX, CZ, 0, LOC_EDGE_XLO, id)
        };
        let op = |d: &mut Deploys, p: &Player, op: u8| {
            let mut ev = EventQueue::default();
            crew_op(d, p, CX, CZ, 0, op, &mut ev);
        };
        assert!(spared(&deploys, MATE) && passes(&deploys, MATE));
        assert!(!spared(&deploys, STRANGER) && !passes(&deploys, STRANGER));

        // The owner leaves: their gun and lock leave the crew with them.
        op(&mut deploys, &owner, ACCESS_OP_CREW_LEAVE);
        assert_eq!(deploys.hearths()[0].crew.members(), &[MATE]);
        assert!(!spared(&deploys, MATE), "the gun stayed with the crew");
        assert!(!passes(&deploys, MATE), "the key lock stayed with the crew");
        assert!(spared(&deploys, oid) && passes(&deploys, oid));

        // The member clears the hearth to themselves: nothing of the
        // owner's comes with it.
        op(&mut deploys, &mate, ACCESS_OP_CREW_CLEAR);
        assert_eq!(deploys.hearths()[0].crew.members(), &[MATE]);
        assert!(
            !spared(&deploys, MATE) && !passes(&deploys, MATE),
            "a clear handed the clearer the owner's gun and lock"
        );

        // The owner walks back in on the hearth's lock: both are back.
        op(&mut deploys, &owner, ACCESS_OP_CREW_JOIN);
        assert!(deploys.hearths()[0].crew.contains(oid));
        assert!(spared(&deploys, MATE) && passes(&deploys, MATE));
        assert!(!spared(&deploys, STRANGER) && !passes(&deploys, STRANGER));
    }

    /// **A spent bag stays down** (exploit sweep 2, base-life#1): lifted and
    /// set back down it would be born ready, and the cooldown would last one
    /// pickup. Ready again, it comes up.
    #[test]
    fn a_spent_bag_cannot_be_lifted_until_it_is_ready() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut gc = GatherContent::probe_fixture();
        gc.stack_max[5] = 10;
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(5, 1)]);
        place_deploy(
            SEED,
            hv(),
            &dc,
            &bc,
            &mut pieces,
            &mut deploys,
            &mut p,
            0,
            3,
            CX,
            CZ,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(last(&ev).0, crate::world::EV_DEPLOY_PLACED);
        let loc = deploys.entries()[0].loc;
        let (x, z) = cell_center(CX, CZ);
        assert!(deploys.claim_bag(&dc, p.id, x, z, 100).is_some());
        let lift = |deploys: &mut Deploys, pieces: &mut Pieces, p: &mut Player, tick| {
            let mut ev = EventQueue::default();
            pick_up(
                &dc,
                &gc,
                pieces,
                deploys,
                p,
                tick,
                CX,
                CZ,
                0,
                loc,
                &mut ev,
                &mut [ItemStack::default(); INV_SLOTS],
            );
            last(&ev)
        };
        let r = lift(&mut deploys, &mut pieces, &mut p, 101);
        assert_eq!(
            (r.0, r.2),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_BAG_SPENT)
        );
        // Anyone else is refused too, and not told why.
        let mut friend = player_at_cell(CX, CZ, &[]);
        friend.id = 9;
        let r = lift(&mut deploys, &mut pieces, &mut friend, 101);
        assert_eq!(
            (r.0, r.2),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_OWNER)
        );
        assert_eq!(deploys.len(), 1, "the spent bag came up");
        lift(&mut deploys, &mut pieces, &mut p, 100 + BAG_COOLDOWN_TICKS);
        assert_eq!(deploys.len(), 0, "a ready bag comes up");
        assert_eq!(crate::craft::inv_count(&p.inv, 5), 1);
    }

    /// **One hand's share of the container store** (exploit sweep 2,
    /// base-life#2): the store is shard-wide and a box is cheap.
    #[test]
    fn one_hand_places_only_its_share_of_the_container_store() {
        let dc = boxed_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 99), (1, 99), (9, 2)]);
        founded(&bc, &mut pieces, &mut p, CX, CZ);
        // The hand's share already standing, far off.
        for (k, b) in deploys.boxes.entries[..MAX_BOXES_PER_OWNER]
            .iter_mut()
            .enumerate()
        {
            *b = BoxRec {
                cx: 100 + k as u16,
                cz: 100,
                owner: p.id,
                ..BoxRec::default()
            };
        }
        deploys.boxes.len = MAX_BOXES_PER_OWNER;
        let mut place = |deploys: &mut Deploys, pieces: &mut Pieces, p: &mut Player| {
            place_deploy(
                SEED,
                hv(),
                &dc,
                &bc,
                pieces,
                deploys,
                p,
                0,
                7,
                CX,
                CZ,
                0,
                LOC_PLANE,
                crate::footprint::Pose::CENTRE,
                &mut ev,
            );
            last(&ev)
        };
        let r = place(&mut deploys, &mut pieces, &mut p);
        assert_eq!(
            (r.0, r.2),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_OWN_CAP)
        );
        // A box of somebody else's in that row, and the same placement goes.
        deploys.boxes.entries[0].owner = 9;
        let r = place(&mut deploys, &mut pieces, &mut p);
        assert_eq!(r.0, crate::world::EV_DEPLOY_PLACED);
    }

    /// **One hand's share of the hearth store** (the reference's softcore
    /// cupboard cap, Nov 2026): the store is shard-wide, and without a share
    /// one player's wood fills it for everyone.
    #[test]
    fn one_hand_places_only_its_share_of_the_hearth_store() {
        let dc = DeployContent::probe_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(0, 99), (2, 1)]);
        founded(&bc, &mut pieces, &mut p, CX, CZ);
        // The hand's share already standing, far off (row 0 is the hearth).
        for k in 0..MAX_HEARTHS_PER_OWNER {
            deploys.entries[k] = DeployRec {
                cx: 100 + 3 * k as u16,
                cz: 100,
                row: 0,
                owner: p.id,
                ..DeployRec::default()
            };
        }
        deploys.len = MAX_HEARTHS_PER_OWNER;
        let mut place = |deploys: &mut Deploys, pieces: &mut Pieces, p: &mut Player| {
            place_deploy(
                SEED,
                hv(),
                &dc,
                &bc,
                pieces,
                deploys,
                p,
                0,
                0,
                CX,
                CZ,
                0,
                LOC_PLANE,
                crate::footprint::Pose::CENTRE,
                &mut ev,
            );
            last(&ev)
        };
        let r = place(&mut deploys, &mut pieces, &mut p);
        assert_eq!(
            (r.0, r.2),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_OWN_CAP)
        );
        // One of them somebody else's, and the same placement goes.
        deploys.entries[0].owner = 9;
        let r = place(&mut deploys, &mut pieces, &mut p);
        assert_eq!(r.0, crate::world::EV_DEPLOY_PLACED);
    }

    /// The probe fixture's box rows plus a turret (row 8, item 12).
    fn turret_fixture() -> DeployContent {
        let mut d = boxed_fixture();
        d.defs[8] = DeployDef {
            arch: ARCH_TURRET,
            placement: PLACE_ANY,
            hp: 1000,
            matter: MATTER_METAL,
            item: 12,
            n_costs: 0,
            costs: [(0, 0); MAX_DEPLOY_COSTS],
        };
        d.def_count = 9;
        d
    }

    /// A turret record and its (empty) box at `(cx, cz)`, placed with no
    /// rules — the turret table's fixture.
    fn stand_turret(deploys: &mut Deploys, cx: u16, cz: u16, owner: u32) {
        assert!(deploys.insert(
            DeployRec {
                cx,
                cz,
                level: 0,
                loc: LOC_PLANE,
                row: 8,
                owner,
                hp: 1000,
                ..DeployRec::default()
            },
            0,
        ));
        let n = deploys.boxes.len;
        deploys.boxes.entries[n] = BoxRec {
            cx,
            cz,
            level: 0,
            loc: LOC_PLANE,
            owner,
            ..BoxRec::default()
        };
        deploys.boxes.len += 1;
    }

    /// **One hand holds only its share of the turret table** (exploit
    /// sweep 2, pve#4): the table is shard-wide.
    #[test]
    fn one_hand_places_only_its_share_of_the_turrets() {
        let dc = turret_fixture();
        let bc = BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        let mut deploys = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player_at_cell(CX, CZ, &[(12, 2)]);
        for k in 0..MAX_TURRETS_PER_OWNER as u16 {
            stand_turret(&mut deploys, 100 + k, 100, p.id);
        }
        let mut place = |deploys: &mut Deploys, pieces: &mut Pieces, p: &mut Player| {
            place_deploy(
                SEED,
                hv(),
                &dc,
                &bc,
                pieces,
                deploys,
                p,
                0,
                8,
                CX,
                CZ,
                0,
                LOC_PLANE,
                crate::footprint::Pose::CENTRE,
                &mut ev,
            );
            last(&ev)
        };
        let r = place(&mut deploys, &mut pieces, &mut p);
        assert_eq!(
            (r.0, r.2),
            (crate::world::EV_DEPLOY_REFUSED, REFUSE_D_OWN_CAP)
        );
        let i = deploys.find_index(100, 100, 0, LOC_PLANE).unwrap();
        deploys.remove_at(i, &dc);
        let r = place(&mut deploys, &mut pieces, &mut p);
        assert_eq!(
            r.0,
            crate::world::EV_DEPLOY_PLACED,
            "one fewer, and it goes"
        );
    }

    /// **A full turret table gives way to a loaded gun** (exploit sweep 2,
    /// pve#4): dry turrets parked first held every entry, and a loaded one
    /// placed after them never got one.
    #[test]
    fn a_full_turret_table_gives_a_dry_entry_up_to_a_loaded_turret() {
        use crate::limits::MAX_TURRETS;
        use crate::turret::{reconcile, Turret, TurretDef, TurretGun};
        const AMMO: u16 = 13;
        const GUN: u16 = 14;
        let mut def = TurretDef::INERT;
        def.guns[0] = TurretGun {
            item: GUN,
            def: crate::sentry::SentryDef::INERT,
            ammo: AMMO,
        };
        def.n = 1;
        let dc = turret_fixture();
        // A turret row that draws nothing needs no wire.
        let pc = crate::power::PowerContent::EMPTY;
        let power = crate::power::Power::new();
        let mut deploys = Deploys::new();
        for k in 0..=MAX_TURRETS as u16 {
            stand_turret(&mut deploys, 100 + k, 100, 1 + k as u32 / 12);
        }
        let mut table = [Turret::default(); MAX_TURRETS];
        let mut slots = [crate::mob::Mob::default(); MAX_TURRETS];
        let held = |table: &[Turret; MAX_TURRETS], cx: u16| {
            table.iter().any(|t| t.live && t.cx == cx && t.cz == 100)
        };
        reconcile(&dc, &deploys, &def, &pc, &power, &mut table, &mut slots);
        let last_cx = 100 + MAX_TURRETS as u16;
        assert!(held(&table, 100) && !held(&table, last_cx), "first come");
        // A dry one stays out while every entry is dry...
        reconcile(&dc, &deploys, &def, &pc, &power, &mut table, &mut slots);
        assert!(!held(&table, last_cx));
        // ...and loaded — a gun and its round — it takes the first dry entry.
        let b = deploys
            .box_index(box_key(last_cx, 100, 0, LOC_PLANE))
            .unwrap();
        deploys.set_box_slot(
            b,
            1,
            ItemStack {
                item: AMMO,
                count: 5,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            },
        );
        deploys.set_box_slot(
            b,
            0,
            ItemStack {
                item: GUN,
                count: 1,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            },
        );
        reconcile(&dc, &deploys, &def, &pc, &power, &mut table, &mut slots);
        assert!(held(&table, last_cx), "a loaded turret got no entry");
        assert!(!held(&table, 100), "the first dry one gave its entry up");
        // A loaded one keeps it.
        reconcile(&dc, &deploys, &def, &pc, &power, &mut table, &mut slots);
        assert!(held(&table, last_cx) && !held(&table, 100));
    }

    /// **A full turret table gives way to a powered gun** too: loaded
    /// turrets with no wire held every entry, and a wired one placed after
    /// them never got one.
    #[test]
    fn a_full_turret_table_gives_an_unpowered_entry_up_to_a_powered_turret() {
        use crate::limits::MAX_TURRETS;
        use crate::power::{Power, PowerContent, WireRec, DAYLIGHT_TICKS};
        use crate::turret::{reconcile, Turret, TurretDef, TurretGun};
        const AMMO: u16 = 13;
        const GUN: u16 = 14;
        const SOLAR: u8 = 9;
        let mut def = TurretDef::INERT;
        def.guns[0] = TurretGun {
            item: GUN,
            def: crate::sentry::SentryDef::INERT,
            ammo: AMMO,
        };
        def.n = 1;
        let mut dc = turret_fixture();
        dc.defs[SOLAR as usize] = DeployDef {
            arch: ARCH_SOLAR,
            ..dc.defs[8]
        };
        dc.def_count = 10;
        let mut pc = PowerContent::EMPTY;
        pc.parts[8].draw_rw = 10;
        pc.parts[SOLAR as usize].out_rw = 20;
        let mut deploys = Deploys::new();
        let stack = |item| ItemStack {
            item,
            count: 5,
            ..ItemStack::EMPTY
        };
        // Every turret loaded, none wired.
        for k in 0..=MAX_TURRETS as u16 {
            stand_turret(&mut deploys, 100 + k, 100, 1 + k as u32 / 12);
            let b = deploys.boxes.len - 1;
            deploys.set_box_slot(b, 0, stack(GUN));
            deploys.set_box_slot(b, 1, stack(AMMO));
        }
        let mut table = [Turret::default(); MAX_TURRETS];
        let mut slots = [crate::mob::Mob::default(); MAX_TURRETS];
        let held = |table: &[Turret; MAX_TURRETS], cx: u16| {
            table.iter().any(|t| t.live && t.cx == cx && t.cz == 100)
        };
        let last_cx = 100 + MAX_TURRETS as u16;
        let mut power = Power::new();
        let noon = DAYLIGHT_TICKS / 2 + crate::limits::DAY_TICKS - crate::limits::DAY_PHASE_TICKS;
        let solve = |deploys: &mut Deploys, power: &mut Power| {
            let mut ev = crate::world::EventQueue::default();
            crate::power::sweep(0, noon, &dc, &pc, deploys, power, &mut ev);
        };
        solve(&mut deploys, &mut power);
        reconcile(&dc, &deploys, &def, &pc, &power, &mut table, &mut slots);
        reconcile(&dc, &deploys, &def, &pc, &power, &mut table, &mut slots);
        assert!(held(&table, 100) && !held(&table, last_cx), "first come");
        // A panel wired to the last one powers it, and it takes an entry.
        assert!(deploys.insert(
            DeployRec {
                cx: 300,
                cz: 100,
                loc: LOC_PLANE,
                row: SOLAR,
                owner: 99,
                hp: 1000,
                ..DeployRec::default()
            },
            0,
        ));
        assert!(deploys.power_mut().add(WireRec {
            from: box_key(300, 100, 0, LOC_PLANE),
            out: 0,
            to: box_key(last_cx, 100, 0, LOC_PLANE),
            inp: 0,
        }));
        solve(&mut deploys, &mut power);
        reconcile(&dc, &deploys, &def, &pc, &power, &mut table, &mut slots);
        assert!(held(&table, last_cx), "a powered turret got no entry");
        assert!(!held(&table, 100), "the first unpowered one gave it up");
        reconcile(&dc, &deploys, &def, &pc, &power, &mut table, &mut slots);
        assert!(held(&table, last_cx) && !held(&table, 100), "it keeps it");
    }
}
