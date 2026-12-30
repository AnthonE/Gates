//! Gather — the first survival verb (DESIGN.md §2, M1). A swing at a
//! standing scatter slot pays yield into the swinger's inventory; enough
//! hits exhaust the slot until a jittered respawn (TERRAIN.md §2: the
//! server owns one bit + one timer per slot — this module is that bit and
//! that timer). Pure and fixed-capacity like everything else in the crate.
//!
//! Content reaches the sim only as a baked `GatherContent` table — the
//! shard bakes it from `content/*.toml` at boot (CLAUDE.md wall 7); the
//! inert `EMPTY` default makes gather a no-op, and `probe_fixture()` is a
//! synthetic table for the parity/replay/alloc gates (fixture, not game
//! content — real numbers never live in code).
//!
//! Verb constants below are proposed defaults, DECISIONS.md §open
//! ("gather verb v0" / "gather bounds & overflow policies" rows).
//! Respawn window is the spoken §open row "node/barrel respawn 20–45 min".

use crate::input::BTN_PRIMARY;
use crate::limits::{INV_SLOTS, MAX_ITEM_DEFS, MAX_SLOT_LIVES};
use crate::loot::{LootContent, LOOT_BARREL};
use crate::movement::{quant_xz, quant_y, POS_XZ_Q, POS_Y_Q};
use crate::rng::{cell_hash, splitmix64};
use crate::terrain::Occupant;
use crate::world::{
    EventQueue, Player, EV_GATHER, EV_GATHER_REFUSED, EV_NODE_STAGE, EV_SLOT_HARVESTED,
    EV_WEAK_MARK,
};
use crate::yaw_lut::yaw_dir;

/// Sentinel: no item. Doubles as the bare-hand "held item".
pub const NO_ITEM: u16 = u16::MAX;

/// Why a gather swing was refused — the low half of `EV_GATHER_REFUSED.b`.
/// Zero is reserved as "no reason" (the consume ledger's posture), so the
/// encoder can refuse it the way `encode_event_consume_refused` refuses a
/// zero reason.
///
/// The node pays nothing for what is in the hand — a torch at a tree, a
/// spear at a stone node, a bare fist at anything swung. The event's high
/// half names the held item (`NO_ITEM` = bare hands) so the client can say
/// *a torch cannot fell a tree* instead of "bare hands" (`NOW.md` §0kit
/// item 2: hotbar 2 is one key from the rock).
pub const REFUSE_G_TOOL: u32 = 1;
/// The held item is a tool for this node and it is **dead** — condition
/// zero with a nonzero ceiling. It stays in the hand and stops being a
/// tool (Q4, operator 2026-08-15); the fix the sentence names is a
/// re-craft, because re-craft is the repair (Q3).
pub const REFUSE_G_BROKEN: u32 = 2;
/// The highest live reason, named rather than counted — the ledger the
/// wire's field width is bounded against (`protocol::event`).
pub const REFUSE_G_MAX: u32 = REFUSE_G_BROKEN;

/// How many looks an ore node is drawn through: whole, then a quarter, a half
/// and three quarters mined (`EV_NODE_STAGE`). The last hit breaks it.
pub const ORE_STAGES: u8 = 4;

/// How much of an ore node's height stands at each stage, per mille: what a
/// swing strikes and a body stands on, and what the drawn node is cut down to
/// (`client::render::ore`). Whole, then four fifths, three fifths, under half.
pub const ORE_STAGE_TOP_PM: [u16; ORE_STAGES as usize] = [1000, 780, 600, 440];

/// Whether gatherable row `ni` is an ore node: stone, metal or sulfur — the
/// three that crumble through [`ORE_STAGES`].
#[inline]
pub const fn is_ore(ni: usize) -> bool {
    matches!(ni, 1..=3)
}

/// The stage an ore node is drawn at with `spent` of its `budget` gone: 0
/// whole, `ORE_STAGES - 1` nearly broken.
#[inline]
pub fn ore_stage(spent: u32, budget: u32) -> u8 {
    if budget == 0 {
        return 0;
    }
    (spent.saturating_mul(ORE_STAGES as u32) / budget).min(ORE_STAGES as u32 - 1) as u8
}

/// The stage a slot record draws its ore node at, or `None` when the record
/// is not a worn ore node: felled, regrowing, untouched or not ore at all.
/// The join walk's reading of [`ore_stage`] — the occupant comes off the
/// shared worldgen, so the record carries no field for it.
pub fn worn_stage(
    seed: u64,
    table: &crate::terrain::ScatterTable,
    haven: &crate::terrain::Haven,
    gc: &GatherContent,
    e: &SlotLife,
) -> Option<u8> {
    if e.respawn_at != 0 || e.grown_at != 0 || e.hits == 0 {
        return None;
    }
    let slot = crate::terrain::scatter(seed, table, haven, e.cx as i32, e.cz as i32);
    let ni = node_index(slot.occupant).filter(|&ni| is_ore(ni))?;
    let st = ore_stage(e.hits as u32, gc.nodes[ni].hits as u32 * HIT_UNIT);
    (st > 0).then_some(st)
}

/// Sentinel cell key: no weak-spot chase in progress (`Player::ws_cell`).
pub const NO_CELL: u32 = u32::MAX;

/// Occupants that can be gathered: Tree, StoneNode, MetalNode, SulfurNode,
/// BerryBush — terrain `Occupant` 1..=5 — and Hemp, `Occupant` 21, at index
/// 5 ([`node_index`]). Rock is not a node and never will be, and neither is
/// a `Shrub`: it is scenery.
///
/// BarrelSlot is not a node either, and is now swingable anyway: it takes
/// hits and exhausts on the same `SlotLives` bit and the same respawn
/// timer, but it has no `NodeDef`, no per-tool yield, no weak spot, and it
/// pays nothing into the swinger's hands. It comes apart into a container
/// (`Swing::Smashed` → `loot.rs`), which is the difference between a tree
/// and a barrel: a tree is a resource and a barrel is a reward.
pub const GATHERABLE_KINDS: usize = 15;

/// The felled tree's stump (`NOW.md` §0stump): the last gatherable row, and
/// the one no `Occupant` names. It is the tree slot's second life — a
/// harvested tree's `SlotLife` pays it out of `hits`, reset to zero at the
/// fell, until the stump is grubbed ([`STUMP_GRUBBED`]); the sapling still
/// comes on the tree's own timer. No new occupant, no wire byte.
pub const STUMP_NODE: usize = 11;

/// The desert's cactus (`Occupant::Cactus`): swung at for cloth. After the
/// stump because the stump's row was there first and a row is a save's
/// address for nothing, but a test's for plenty.
pub const CACTUS_NODE: usize = 12;

/// Wild corn by a lake (`Occupant::WildCorn`), picked by hand for corn and
/// a seed; and the wild pumpkin beside it. Appended, as the cactus was.
pub const WILD_CORN_NODE: usize = 13;
/// See [`WILD_CORN_NODE`].
pub const WILD_PUMPKIN_NODE: usize = 14;

/// A harvested tree's `SlotLife::hits` once its stump is spent: nothing left
/// to swing at until the sapling. Not a count any budget reaches.
pub const STUMP_GRUBBED: u16 = u16::MAX;

/// Scan-target index for a barrel slot — one past the gatherable range,
/// so the 3×3 scan ranks nodes and barrels against each other by distance
/// with one comparison. One arm, one target: a tree standing nearer than
/// a barrel still wins the swing.
const BARREL_TARGET: usize = GATHERABLE_KINDS;

/// Everything a swing smashes into loot, in scan-target order from
/// `BARREL_TARGET`: the occupant and the `loot::LOOT_*` table it rolls.
/// A road sign and an oil barrel are barrels with their own tables.
const SMASHABLES: [(Occupant, usize); 3] = [
    (Occupant::BarrelSlot, LOOT_BARREL),
    (Occupant::OilBarrel, crate::loot::LOOT_OIL_BARREL),
    (Occupant::RoadSign, crate::loot::LOOT_ROADSIGN),
];

/// The smashable at scan target `target`, or `None` for a node.
#[inline]
fn smashable(target: usize) -> Option<(Occupant, usize)> {
    target
        .checked_sub(BARREL_TARGET)
        .and_then(|i| SMASHABLES.get(i).copied())
}

/// Tool rows one node archetype can carry (alpha data uses ≤ 4 + hand;
/// bake refuses past this). Structural cap, not a knob.
pub const MAX_TOOLS_PER_NODE: usize = 8;

/// Ticks between swings while the primary button is held: ~47 swings/min
/// at 30 Hz, the melee-band cadence. Paid per swing, hit or whiff.
pub const SWING_INTERVAL_TICKS: u64 = 38;

/// Ticks from a swing being taken to its blow landing: **4 (133 ms)**, the
/// strike both swing animations draw — the first-person arc's apex
/// (`viewmodel::swing_apex_s`) and the remote body's `Sword_Attack` as it is
/// played (`client/tests/rig_asset.rs` holds both to this). Fast, the way
/// the reference swings (operator, 2026-10-17: *"it swings pretty fast and
/// almost seems to linger at most of the force is out"*). The blow is cast
/// with the aim and the lag-comp favour of the strike tick, so what is
/// judged is what the swinger watched the weapon land on.
pub const STRIKE_DELAY_TICKS: u64 = 4;
const _: () = assert!(STRIKE_DELAY_TICKS >= 1 && STRIKE_DELAY_TICKS < SWING_INTERVAL_TICKS);

/// Budget one unmarked swing spends against a node's pool, and the
/// denominator every proportional payout divides by. A node holds
/// `NodeDef::hits × HIT_UNIT`; `SlotLife::hits` counts budget SPENT, not
/// swings landed, which is what lets a marked swing take a bigger bite
/// without paying more in total (`NodeDef::weak_pct`). 100 so a content
/// percentage lands on it exactly. Structural, not a knob.
pub const HIT_UNIT: u32 = 100;
/// Reach at a node in metres, whatever is in hand. Since melee aim v1 (2026-09-05) this is the
/// length of the swing's **ray** at a node — `melee::Reaches::node` — and
/// no longer the radius of a planar cone; the cone (`CONE_COS`, 30°) and its
/// ±3 m vertical window (`DY_MAX_M`) are gone with the planar pick, and
/// `melee.rs`'s header says why.
pub const REACH_M: f32 = 2.0;
/// Standing inside the node (≤ 0.2 m planar) has no bearing to judge — the
/// weak-spot sector test skips it, and so does the client's mirror of that
/// test. It used to bypass the aim cone as well; the cone is gone and the
/// ray hits a node it starts inside at once (`melee::cylinder_span`).
pub const POINT_BLANK_M2: f32 = 0.04;

/// Weak-spot sector half-angle 45°: cos authored offline (√2/2), no trig
/// at runtime. A hit landed while standing inside the mark's sector pays
/// the content's `weak_spot_bonus_pct` extra (DECISIONS.md §open, "gather
/// verb v0").
pub const WEAK_COS: f32 = 0.707_106_77;

/// Node respawn window in ticks: 20–45 min at 30 Hz (DECISIONS.md §open,
/// "node/barrel respawn").
pub const RESPAWN_MIN_TICKS: u64 = 36_000;
pub const RESPAWN_RANGE_TICKS: u64 = 45_000;

/// The seed a node's, barrel's, pickup's or world crate's respawn jitter
/// draws from: the world seed under its secret (`rng::salted`). Keyed on
/// the bare seed, the cell and a tick the harvester picks (the finishing
/// swing, the pick, the first take), a script read the jitter ahead and
/// chose the tick with the shortest wait. A salt of 0 is the seed.
#[inline]
pub fn respawn_seed(seed: u64, salt: u64) -> u64 {
    crate::rng::salted(seed, salt, CH_RESPAWN_SALT)
}

/// [`respawn_seed`]'s channel, apart from every other stream on the salt.
const CH_RESPAWN_SALT: u64 = 0x7265_7370_6177_6e31;

/// Tree regrowth (tree growth v0): a felled tree's stump stands for the
/// respawn window above, then a sapling sprouts in the same cell and grows
/// to the tree it was over this long — an hour at 30 Hz. The reference
/// refills its forests from spawn populations at random spots; ours keeps
/// the tree where it stood (`reference/SPAWN.md` §9.2) and lets you watch
/// it come back.
pub const TREE_GROW_TICKS: u64 = 108_000;
/// A fresh sapling's size, per mille of the tree it will be.
pub const SAPLING_PM: u16 = 150;
/// Growth is collided and paid in this many steps, so the client's
/// predictor and the server agree about a sapling's trunk exactly.
pub const GROW_STAGES: u64 = 16;

/// A picked plant grows back the same way, quicker: a berry bush, a hemp
/// plant or a wild crop comes back as a sprout where it was picked and is grown three
/// minutes later — and only then can be picked again, so a berry bush comes
/// back bare and fruits when it is grown.
pub const PLANT_GROW_TICKS: u64 = 5_400;

/// How long a slot that stood `occ` (`terrain::Occupant as u8`, as
/// [`SlotLife::occ`] keeps it) takes to grow back once its timer runs out,
/// or `None` for one that comes back whole: a node, a barrel, a crate.
pub const fn grow_span(occ: u8) -> Option<u64> {
    if occ == Occupant::Tree as u8 {
        Some(TREE_GROW_TICKS)
    } else if occ == Occupant::BerryBush as u8
        || occ == Occupant::Hemp as u8
        || occ == Occupant::WildCorn as u8
        || occ == Occupant::WildPumpkin as u8
    {
        Some(PLANT_GROW_TICKS)
    } else {
        None
    }
}

/// How big a tree growing until `grown_at` is at `now`, per mille of full
/// size, in `GROW_STAGES` steps. `grown_at == 0` (not growing) or a tick
/// past it is a full tree.
#[inline]
pub fn grow_pm(grown_at: u64, now: u64) -> u16 {
    grow_pm_over(grown_at, now, TREE_GROW_TICKS)
}

/// [`grow_pm`] for something that takes `span` ticks to grow.
#[inline]
pub fn grow_pm_over(grown_at: u64, now: u64, span: u64) -> u16 {
    if grown_at == 0 || now >= grown_at || span == 0 {
        return 1000;
    }
    let left = (grown_at - now).min(span);
    let stage = (span - left) * GROW_STAGES / span;
    SAPLING_PM + ((1000 - SAPLING_PM) as u64 * stage / GROW_STAGES) as u16
}

/// Young wild trees (tree ages v0): a fresh wipe's forest is not all one
/// age. This share of its trees, per mille, are young when the world is
/// made, and each grows to its adult size by a tick of its own, spread
/// evenly over [`WILD_GROW_TICKS`] — so at the wipe they stand at every
/// size from a sapling's up, and a day of uptime later the stand is grown.
/// The reference's trees never grow (devblog 58: *"kind of a binary
/// process"*); ours do, and a stand that grows up over the wipe's first day
/// is the same curve as a felled tree's regrowth, slower.
///
/// **A pure function of `(seed, cell, tick)`**, as the scatter is: no
/// store entry, no wire, no save. The life store answers instead only for a
/// tree it has felled (`SlotLives::tree_pm`).
pub const WILD_YOUNG_PM: u64 = 400;
/// How long the wild stand takes to grow up: a day of uptime at 30 Hz.
pub const WILD_GROW_TICKS: u64 = 2_592_000;
const CH_AGE: u32 = 108;

/// The tick the wild tree at this cell is grown by, or 0 for one that was
/// already grown when the world was made.
pub fn wild_grown_at(seed: u64, cx: u16, cz: u16) -> u64 {
    let v = cell_hash(seed, cx as i32, cz as i32, CH_AGE) % 1000;
    if v >= WILD_YOUNG_PM {
        0
    } else {
        (v + 1) * WILD_GROW_TICKS / WILD_YOUNG_PM
    }
}

/// How big a tree nobody has felled is at `now`, per mille of its adult
/// size, in [`GROW_STAGES`] steps.
#[inline]
pub fn wild_pm(seed: u64, cx: u16, cz: u16, now: u64) -> u16 {
    grow_pm_over(wild_grown_at(seed, cx, cz), now, WILD_GROW_TICKS)
}

/// A grown tree's wood, per mille of the content's `hits`, by its size
/// class (tree size classes v0): its scale's share of the mean
/// (`terrain::TREE_SCALE_MEAN`), so a large tree pays up to ~19 % more than
/// the row and a small one ~35 % less, and the island's wood is unchanged.
/// The pay per hit stays flat — devblog 162 flattened it, *"the remaining
/// smaller trees now yield the same resources per hit as the big trees"*;
/// what a small tree lacks is hits.
#[inline]
pub fn tree_wood_pm(scale: f32) -> u32 {
    (scale * (1000.0 / crate::terrain::TREE_SCALE_MEAN)).clamp(1.0, 2000.0) as u32
}

/// Noise channel for respawn jitter (worldgen channels live in terrain.rs;
/// this one is sim-side and collides with nothing below 96).
const CH_RESPAWN: u32 = 97;
/// Noise channel for the weak-spot mark heading.
const CH_WEAK: u32 = 98;

/// One gatherable archetype's baked rules. `output == NO_ITEM` ⇒ not
/// gatherable (the inert default).
#[derive(Clone, Copy, Debug)]
pub struct NodeDef {
    /// Item index this node yields.
    pub output: u16,
    /// Unmarked swings to exhaust the node. The node's whole payout is
    /// `hits × yield_for(tool)` however it is struck — see `weak_pct`.
    pub hits: u16,
    /// Units per bare-hand swing.
    pub hand_yield: u16,
    /// Extra **budget** a marked swing consumes, % (content
    /// `weak_spot_bonus_pct`); 0 disables the mark for this archetype.
    ///
    /// **The mark buys speed, not yield** (operator, 2026-08-09; the
    /// reference's own model, `reference/RIPLIST.md` §4.3 — Facepunch:
    /// *"you will not actually earn more resources, but by using skill
    /// and good aim you can harvest the ore faster"*). A node holds
    /// `hits × HIT_UNIT` of budget; an unmarked swing spends `HIT_UNIT`
    /// and a marked one spends `HIT_UNIT + weak_pct`, and pay is
    /// proportional to the budget spent. So the total is invariant and
    /// the skilled player empties the node in fewer swings — where the
    /// old model paid them 1.5× and made them richer instead.
    pub weak_pct: u16,
    /// Share of the node's whole payout withheld from the per-swing pay
    /// and handed over on the swing that exhausts it, % (content
    /// `finish_bonus_pct`); 0 pays evenly.
    ///
    /// The reference's anti-cherry-picking rule (Devblog 166, *"The final
    /// hit will yield a bonus of about 20% of the total, which is not only
    /// satisfying but should mitigate cherry picking"* — their own hedge
    /// on the 20%, so ours is a reading of it, not a taken constant).
    /// Their tree splits the same way at half: *"You now receive half
    /// while harvesting and the other half as a finishing bonus"*
    /// (Devblog **186**, not 187 — the fall is the tell, not the
    /// trigger). It is a *redistribution*, never a bonus on top — a node
    /// abandoned half-struck is worth strictly less per swing than one
    /// finished.
    ///
    /// **Not modelled:** theirs pays this bonus only to a proper tool
    /// (Devblog 166: *"Bone clubs and stones do not trigger it"*), so our
    /// rock finishes a node for full value where theirs pays nothing.
    pub finish_pct: u16,
    /// (item index, units per swing) rows; `(NO_ITEM, 0)` = empty row.
    pub tools: [(u16, u16); MAX_TOOLS_PER_NODE],
    /// (item index, condition loss per landed hit) rows, hundredths of a
    /// point; `(NO_ITEM, 0)` = empty row. Keyed per **(tool, node)**
    /// exactly as `tools` is, because that is the reference's own model
    /// (`reference/DURABILITY.md` §2: a metal hatchet pays 0.3 on a tree
    /// and 1.0 on flesh) — **the table IS the wrong-tool predicate, there
    /// is no predicate to port**. A tool with no row here wears nothing on
    /// this node; content validation (V4) is what guarantees every tool a
    /// node pays has one.
    pub wear: [(u16, u16); MAX_TOOLS_PER_NODE],
    /// (item index, unmarked swings that tool takes to exhaust the node)
    /// rows; `(NO_ITEM, 0)` = empty row, and a tool with no row takes
    /// `hits`. The payout never moves with it, only the time: a rock and an
    /// axe fell the same tree, and the rock is at it far longer.
    pub swings: [(u16, u16); MAX_TOOLS_PER_NODE],
    /// A second thing this node pays, flat: `(item index, units per swing)`,
    /// `(NO_ITEM, 0)` for the nodes that pay one thing. Deliberately **not**
    /// tool-scaled and **not** weak-spot bonused — a bush pays its berries
    /// to a bare hand exactly as it pays them to a hatchet, because picking
    /// is not chopping. The primary keeps both, so the tool ladder and the
    /// glint still mean what they meant.
    pub secondary: (u16, u16),
}

impl NodeDef {
    pub const INERT: Self = Self {
        output: NO_ITEM,
        hits: 0,
        hand_yield: 0,
        weak_pct: 0,
        finish_pct: 0,
        tools: [(NO_ITEM, 0); MAX_TOOLS_PER_NODE],
        wear: [(NO_ITEM, 0); MAX_TOOLS_PER_NODE],
        swings: [(NO_ITEM, 0); MAX_TOOLS_PER_NODE],
        secondary: (NO_ITEM, 0),
    };

    /// Units this node pays per swing of `held` (falls back to the hand
    /// row when the held item has no tool row — punching with wood in
    /// hand is still punching).
    pub fn yield_for(&self, held: u16) -> u16 {
        if held != NO_ITEM {
            for &(item, per_hit) in self.tools.iter() {
                if item == held {
                    return per_hit;
                }
            }
        }
        self.hand_yield
    }

    /// Budget one swing of `held` spends, marked or not. Rounded up, so
    /// the row's own count of unmarked swings empties a full-size node.
    pub fn bite_for(&self, held: u16, marked: bool) -> u32 {
        let mut bite = HIT_UNIT;
        if held != NO_ITEM {
            for &(item, swings) in self.swings.iter() {
                if item == held && swings > 0 {
                    bite = (self.hits as u32 * HIT_UNIT).div_ceil(swings as u32);
                }
            }
        }
        if marked {
            bite + bite * self.weak_pct as u32 / 100
        } else {
            bite
        }
    }

    /// Condition this node takes off one landed hit of `held`, in
    /// hundredths of a point. Zero for a bare hand and for any tool the
    /// wear table has no row for — per **(tool, node)**, never per tool,
    /// which is the whole design (`wear`'s doc).
    pub fn wear_for(&self, held: u16) -> u16 {
        if held != NO_ITEM {
            for &(item, loss) in self.wear.iter() {
                if item == held {
                    return loss;
                }
            }
        }
        0
    }
}

/// The whole gather ruleset the sim knows: per-archetype node rules plus
/// per-item stack ceilings. Construction input like the seed — the WAL
/// pins the content hash it was baked from (CONTENT.md §0).
#[derive(Clone, Copy, Debug)]
pub struct GatherContent {
    /// Indexed by [`node_index`]: `Occupant as usize - 1` for Tree..BerryBush,
    /// then Hemp.
    pub nodes: [NodeDef; GATHERABLE_KINDS],
    pub stack_max: [u16; MAX_ITEM_DEFS],
    /// Maximum condition per item, hundredths of a point (content
    /// `condition_max`; item durability v0). **Absent means 0 means never
    /// wears and can never be repaired** — the schema default IS the rule
    /// for non-tools, so wood, stone and every consumable sit at 0 and
    /// nothing ever asks about them. A fresh stack of an item with a
    /// nonzero row is minted at this value (`inv_add`'s `cond`), and a
    /// stack of it at `cond == 0` is a **dead tool**: still in the hand,
    /// no longer a tool (`swing`'s Q4 guard).
    pub cond_max: [u16; MAX_ITEM_DEFS],
    /// Hundredths of condition burned per minute while this item is held
    /// up lit (content `light_burn`; torch fuel v0). **Zero means the item
    /// is not a light at all** — the rate is the predicate, because an
    /// item that lit the world for nothing would be a decoration instead
    /// of `ALPHA.md` §1's tradeoff. Content rule V8 refuses a nonzero row
    /// with no `cond_max` to spend, and V9 holds it under `u16::MAX`,
    /// which is what bounds `light::step`'s debit to one point a tick.
    pub light_burn: [u16; MAX_ITEM_DEFS],
    /// A ceiling for `cond` used as DATA rather than wear (content
    /// `cond_carries`): a seed's clone genes (`farm::GENOME_VALUES`) or a
    /// blueprint's target plus one (`MAX_ITEM_DEFS`). Zero for everything
    /// else. Only the condition walls read it ([`Self::cond_cap_of`]); a
    /// mint still stamps `cond_max`, so every minted seed is a blank one.
    pub cond_cap: [u16; MAX_ITEM_DEFS],
    pub item_count: u16,
}

impl GatherContent {
    /// The stack ceiling for an item, total over every `u16` — an index
    /// past the table reads as zero, which every caller already treats as
    /// "the ladder cannot size this, so it cannot be carried"
    /// (`backpack.rs`'s loot skip, `inventory.rs`'s `REFUSE_M_UNSTACKABLE`).
    /// The bounds test lived inlined at each call site; one item id arrives
    /// from the wire and one from a WAL, so it wants to be one function.
    pub fn stack_max_of(&self, item: u16) -> u16 {
        if (item as usize) < MAX_ITEM_DEFS {
            self.stack_max[item as usize]
        } else {
            0
        }
    }

    /// The condition ceiling for an item — `stack_max_of`'s shape for
    /// `cond_max`'s reason: one id arrives from the wire and one from a
    /// WAL, and an index past the table reads as "carries no condition",
    /// which is what every caller already does with 0.
    pub fn cond_max_of(&self, item: u16) -> u16 {
        if (item as usize) < MAX_ITEM_DEFS {
            self.cond_max[item as usize]
        } else {
            0
        }
    }

    /// The highest `cond` a stack of `item` may legally carry: its wear
    /// ceiling, or the data it carries (`cond_cap`), whichever is higher.
    /// The save walls (`server/src/cond.rs`) and `World::clamp_conditions`
    /// ask this; mints keep asking [`Self::cond_max_of`].
    pub fn cond_cap_of(&self, item: u16) -> u16 {
        if (item as usize) < MAX_ITEM_DEFS {
            self.cond_max[item as usize].max(self.cond_cap[item as usize])
        } else {
            0
        }
    }

    /// The burn rate for an item — `cond_max_of`'s shape and for its
    /// reason, and an index past the table reads as "not a light", which
    /// is what a zero already means everywhere else.
    pub fn light_burn_of(&self, item: u16) -> u16 {
        if (item as usize) < MAX_ITEM_DEFS {
            self.light_burn[item as usize]
        } else {
            0
        }
    }

    /// Whether some node pays this item a tool's yield — a hatchet, a
    /// pickaxe, the rock (`combat::drawn_weapon`).
    pub fn is_tool(&self, item: u16) -> bool {
        item != NO_ITEM
            && self
                .nodes
                .iter()
                .any(|n| n.tools.iter().any(|&(t, per)| t == item && per > 0))
    }

    /// Inert: nothing is gatherable. `World::new` starts here; the boot
    /// path installs the baked table before the first tick.
    pub const EMPTY: Self = Self {
        nodes: [NodeDef::INERT; GATHERABLE_KINDS],
        stack_max: [0; MAX_ITEM_DEFS],
        cond_max: [0; MAX_ITEM_DEFS],
        light_burn: [0; MAX_ITEM_DEFS],
        cond_cap: [0; MAX_ITEM_DEFS],
        item_count: 0,
    };

    /// Synthetic table for the parity/replay/alloc gates. Deliberately
    /// unlike game content: outputs double as tools (item 0 gathers item
    /// 1 faster and vice versa) so bot runs cover the tool-yield path the
    /// moment a bot's slot 0 fills. Real values bake from content/*.toml.
    pub fn probe_fixture() -> Self {
        let mut c = Self::EMPTY;
        // Twelve. Every index below 11 is spoken for by a fixture
        // deployable's `item` (hearth 2, workbench 3, door 4, bag 5, fire
        // 6, lock 7, recycler 8, research table 10) plus the box that
        // `deploy.rs`'s `boxed_fixture` appends at 9. Two deployables
        // sharing an item is what `DeployContent::probe_fixture` warns
        // about at the lock row — the give-back hands out the wrong
        // object — so the fixture widens rather than doubling up.
        //
        // Item 11 is the research table's paper (research table v1,
        // `ResearchContent::probe_fixture`): a stack of ONE, like the
        // shipped blueprint, so the fixture's paper can never merge — and
        // no ceiling, since its `cond` carries the target.
        c.item_count = 12;
        let mut i = 0;
        while i < 11 {
            c.stack_max[i] = 100;
            i += 1;
        }
        c.stack_max[11] = 1;
        // The two items the nodes below use as tools carry condition, so
        // wear rides the parity/replay/alloc surfaces the moment a bot
        // gathers with one — and since gathered stacks are minted at the
        // item's own ceiling (`inv_add`'s `cond`), the tool-yield path
        // this fixture exists for keeps working while it wears. Values
        // distinct from each other and from every stack ceiling, so a
        // transposed field cannot hide (event_roles' discipline 2).
        c.cond_max[0] = 400;
        c.cond_max[1] = 300;
        // Item 0 is the fixture's light, so torch fuel rides the parity,
        // replay and alloc surfaces the moment a bot holds one up. The
        // rate is deliberately NOT the shipped torch's 1 000 and
        // deliberately not item 0's `cond_max`, for the reason above: a
        // fixture that matches the game, or that reuses a neighbouring
        // column's number, hides a bake or a lookup that read the wrong
        // one. Item 1 stays unlit so the "held item is not a light"
        // branch has a fixture item too.
        c.light_burn[0] = 600;
        // (output, hits, hand, weak %, finish %, tool-item, tool-yield,
        // wear-per-hit). Finish shares are deliberately varied and
        // deliberately NOT the shipped content's — a fixture that matches
        // the game hides a bake that ignores the column. Wear rates vary
        // per (tool, node) for the same reason: one rate everywhere hides
        // a `wear_for` that reads the tool and ignores the node.
        type FixtureRow = (u16, u16, u16, u16, u16, u16, u16, u16);
        let rows: [FixtureRow; GATHERABLE_KINDS] = [
            // Tree and Bush withhold nothing, so the mark and side-payout
            // gates read pay directly. Stone and Sulfur carry the finish
            // coverage, at different shares and deliberately NOT the
            // shipped content's — a fixture that matches the game hides a
            // bake that ignores the column.
            (0, 4, 7, 100, 0, 1, 13, 7),     // Tree
            (1, 5, 6, 50, 40, 0, 11, 5),     // StoneNode
            (2, 6, 3, 25, 0, 0, 9, 3),       // MetalNode: pays evenly
            (3, 6, 3, 75, 10, 1, 9, 2),      // SulfurNode
            (4, 1, 10, 0, 0, NO_ITEM, 0, 0), // BerryBush: one-hit pickup, no mark
            (5, 1, 8, 0, 0, NO_ITEM, 0, 0),  // Hemp: the same pickup, its own item
            (1, 1, 20, 0, 0, NO_ITEM, 0, 0), // StonePile
            (0, 1, 20, 0, 0, NO_ITEM, 0, 0), // WoodPile
            (2, 1, 15, 0, 0, NO_ITEM, 0, 0), // MetalPile
            (3, 1, 10, 0, 0, NO_ITEM, 0, 0), // SulfurPile
            (4, 1, 3, 0, 0, NO_ITEM, 0, 0),  // MushroomPatch
            (0, 3, 0, 0, 0, 1, 5, 4),        // Stump: the tree's tool, a smaller pool
            (5, 2, 0, 0, 0, 0, 6, 3),        // Cactus: hemp's item off a tool
            (4, 1, 2, 0, 0, NO_ITEM, 0, 0),  // WildCorn: a hand pickup
            (4, 1, 1, 0, 0, NO_ITEM, 0, 0),  // WildPumpkin
        ];
        let mut k = 0;
        while k < GATHERABLE_KINDS {
            let (out, hits, hand, weak, finish, tool, per, wear) = rows[k];
            c.nodes[k] = NodeDef {
                output: out,
                hits,
                hand_yield: hand,
                weak_pct: weak,
                finish_pct: finish,
                tools: [(NO_ITEM, 0); MAX_TOOLS_PER_NODE],
                wear: [(NO_ITEM, 0); MAX_TOOLS_PER_NODE],
                secondary: (NO_ITEM, 0),
                swings: [(NO_ITEM, 0); MAX_TOOLS_PER_NODE],
            };
            if tool != NO_ITEM {
                c.nodes[k].tools[0] = (tool, per);
                c.nodes[k].wear[0] = (tool, wear);
            }
            k += 1;
        }
        // The bush pays item 0 on the side — the same item
        // `SurvivalContent::probe_fixture` makes food, so the secondary
        // payout is on the walls that run this fixture rather than only in
        // a unit test, and the two fixtures agree about what food is.
        c.nodes[4].secondary = (0, 3);
        c
    }
}

/// Gatherable index of an occupant, or None for Rock/Barrel/Shrub/None.
///
/// Written out rather than `o as usize - 1`: hemp arrived at `Occupant` 16,
/// past the crates, so the arithmetic stopped being the map, and a `match`
/// is what makes the next plant a compile error instead of a wrong row.
#[inline]
pub const fn node_index(o: Occupant) -> Option<usize> {
    match o {
        Occupant::Tree => Some(0),
        Occupant::StoneNode => Some(1),
        Occupant::MetalNode => Some(2),
        Occupant::SulfurNode => Some(3),
        Occupant::BerryBush => Some(4),
        Occupant::Hemp => Some(5),
        Occupant::StonePile => Some(6),
        Occupant::WoodPile => Some(7),
        Occupant::MetalPile => Some(8),
        Occupant::SulfurPile => Some(9),
        Occupant::MushroomPatch => Some(10),
        Occupant::Cactus => Some(CACTUS_NODE),
        Occupant::WildCorn => Some(WILD_CORN_NODE),
        Occupant::WildPumpkin => Some(WILD_PUMPKIN_NODE),
        Occupant::None
        | Occupant::Rock
        | Occupant::BarrelSlot
        | Occupant::CrateSlot
        | Occupant::HavenShelter
        | Occupant::CacheSlot
        | Occupant::WaystationCanopy
        | Occupant::GreenCrate
        | Occupant::BlueCrate
        | Occupant::EliteCrate
        | Occupant::OilBarrel
        | Occupant::RoadSign
        | Occupant::FoodCrate
        | Occupant::CarWreck
        | Occupant::TireStack
        | Occupant::Vault
        | Occupant::Shrub => None,
    }
}

/// Whether `E` picks this occupant by hand ([`pick`]): the berry bush, hemp,
/// the wild crops by the lakes and the ground pickups. A shrub is scenery
/// and has nothing to pick.
#[inline]
pub const fn pickable(o: Occupant) -> bool {
    matches!(
        o,
        Occupant::BerryBush | Occupant::Hemp | Occupant::WildCorn | Occupant::WildPumpkin
    ) || o.is_pickup()
}

/// What the 3×3 scan may aim at: a gatherable index, or `BARREL_TARGET`.
/// `None` for Rock, empty cells and every [`pickable`] — the things a swing
/// passes through. A berry bush, hemp, wild corn or pumpkin and a ground
/// pickup are picked by hand with `E` ([`pick`], `Command::Pick`), never
/// swung at (operator, 2026-10-02).
#[inline]
pub(crate) fn target_index(o: Occupant) -> Option<usize> {
    match node_index(o) {
        Some(_) if pickable(o) => None,
        Some(ni) => Some(ni),
        None => SMASHABLES
            .iter()
            .position(|(so, _)| *so == o)
            .map(|i| BARREL_TARGET + i),
    }
}

/// Terrain occupant ordinal of a scan target — the value
/// `EV_SLOT_HARVESTED` names in field `b`. The event says *what* stopped
/// standing there, not which row of the gather table it came from: a
/// barrel has no row. [`node_index`] backwards.
#[inline]
fn occupant_of(target: usize) -> u32 {
    match smashable(target) {
        Some((o, _)) => o as u32,
        None => {
            (match target {
                0 => Occupant::Tree,
                1 => Occupant::StoneNode,
                2 => Occupant::MetalNode,
                3 => Occupant::SulfurNode,
                4 => Occupant::BerryBush,
                5 => Occupant::Hemp,
                6 => Occupant::StonePile,
                7 => Occupant::WoodPile,
                8 => Occupant::MetalPile,
                9 => Occupant::SulfurPile,
                10 => Occupant::MushroomPatch,
                CACTUS_NODE => Occupant::Cactus,
                WILD_CORN_NODE => Occupant::WildCorn,
                WILD_PUMPKIN_NODE => Occupant::WildPumpkin,
                // STUMP_NODE: what stood here was a tree.
                _ => Occupant::Tree,
            }) as u32
        }
    }
}

/// What a swing did, for the caller that owns the stores gather does not.
///
/// Two variants where there were four. `Free` and `Refused` were the
/// planar pick's fall-through contract — *the node did not take it, so
/// hand the arm on to flesh (and, for `Free`, to structure)* — and a ray
/// has no fall-through: `melee::cast` hands `land` exactly one occupant,
/// the one the arm reached first, and whatever it does about it, the swing
/// ends there. A node that refuses a tool absorbs the swing as a thunk,
/// because it is physically in the way; the person beside it is hit by
/// aiming at the person (`tests/melee_aim.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Swing {
    /// The node took it — paid, refused, or inert — or the bow took the arm
    /// first and there was no swing to land.
    Absorbed,
    /// A barrel came apart. The swing is spent; what falls out is the
    /// caller's to roll, because it owns the container store and gather
    /// deliberately does not. Address is the smashed slot's own quantized
    /// position — the sim sims on the values it transmits, so the
    /// container stands exactly where the client drew the barrel.
    Smashed {
        /// The `loot::LOOT_*` table the smashed thing rolls.
        table: u8,
        cx: u16,
        cz: u16,
        qx: i32,
        qy: i32,
        qz: i32,
    },
}

/// One inventory slot. Empty ⇔ `count == 0`; emptied slots zero **all
/// four** fields so the state hash stays canonical.
///
/// `cond` is the stack's condition in **hundredths of a point** (item
/// durability v0, DECISIONS.md 2026-08-15): 10 000 is the reference's
/// 100-point stone hatchet, and the wear per landed hit is
/// `NodeDef::wear_for`'s (tool, node) row. Zero means either "this item
/// carries no condition" (`GatherContent::cond_max_of` = 0 — wood, stone,
/// every non-tool) or "this tool is dead" — the two are told apart by the
/// content table, never by the stack (`gather::swing`'s Q4 guard). Last
/// field on purpose: `item` and `count` keep their bit positions, so every
/// codec that moved for this moved loudly (wall 6) and none silently.
///
/// A field on the stack rather than a side table, and the reason is the
/// failure mode: a missed site here is a **build error**, where a missed
/// site under a side table is a wrong condition with the goldens, replay
/// and clippy all green (the section-open row's three-green-gates shape).
///
/// `skin` is the look this one item wears: a skin's catalog id
/// (`skin::SkinDef::catalog`, the `catalogId` of the platform's item
/// contract), 0 for the item's own look. It is Rust's `Item.skin`: a fact
/// about the instance, not the player. Ownership is checked once, where a
/// skin is put on (`craft::enqueue`, `skin::reskin`), and the skin then
/// travels with the item through every move, bag, box, death and save, so a
/// looted skinned rifle still wears its skin. The catalog id rather than a
/// baked row, so adding or removing a catalog row never repaints a saved
/// item; an id the running content does not know draws as the plain item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemStack {
    pub item: u16,
    pub count: u16,
    pub cond: u16,
    pub skin: u16,
    /// What this one item remembers, by its content row's `data` kind
    /// (`GatherContent::data_of`): a gun's attachments, rounds and round
    /// (`gun_data`), a vessel's water, a seed's genes, a blueprint's
    /// recipe. 0 for everything else. Rust's `Item.instanceData`, inline
    /// so it travels with the stack through every move, box, bag, death
    /// and save the way `skin` does.
    pub data: u32,
}

impl ItemStack {
    /// The empty stack, and the base every literal builds on
    /// (`ItemStack { item, count, ..ItemStack::EMPTY }`), so a new field
    /// is one line here rather than eight hundred elsewhere.
    pub const EMPTY: Self = Self {
        item: 0,
        count: 0,
        cond: 0,
        skin: 0,
        data: 0,
    };

    /// Bytes on disk and in the digest: item, count, condition, skin and
    /// data, little-endian. The one layout every save loop and
    /// `state_hash` share.
    pub const BYTES: usize = 12;

    pub fn to_le(&self) -> [u8; Self::BYTES] {
        let mut b = [0u8; Self::BYTES];
        b[0..2].copy_from_slice(&self.item.to_le_bytes());
        b[2..4].copy_from_slice(&self.count.to_le_bytes());
        b[4..6].copy_from_slice(&self.cond.to_le_bytes());
        b[6..8].copy_from_slice(&self.skin.to_le_bytes());
        b[8..12].copy_from_slice(&self.data.to_le_bytes());
        b
    }

    /// The raw read; the canonical-empty check is [`Self::canonical`].
    pub fn from_le(b: &[u8]) -> Self {
        let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        Self {
            item: u16_at(0),
            count: u16_at(2),
            cond: u16_at(4),
            skin: u16_at(6),
            data: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
        }
    }

    /// An empty slot is all zeros: "0 of item 7" (or a forgotten
    /// condition, skin or data) hashes differently from the empty slot
    /// the sim produces, so a loader refuses it.
    pub fn canonical(&self) -> bool {
        self.count > 0 || *self == Self::EMPTY
    }

    /// Two stacks are one kind and may merge: same item, look, condition
    /// and data — two genomes, two skins or two loaded guns never join.
    pub fn joins(&self, other: &Self) -> bool {
        self.item == other.item
            && self.skin == other.skin
            && self.cond == other.cond
            && self.data == other.data
    }
}

/// Add `amount` of `item` to an inventory: top up matching stacks in slot
/// order, then fill empty slots. Returns what actually fit.
///
/// **What does not fit is destroyed here, and that is now the exception
/// rather than the rule** — `inv_add_spilling` is the payout adder, and it
/// hands the remainder to a caller-owned spill buffer that `world.rs`
/// stands up as a bag at the player's feet. This bare form stays for the
/// paths that genuinely have nowhere to put a leftover (a container write,
/// an admin give) and for `inv_add_spilling`'s own two calls.
///
/// A `stack_max` of zero adds nothing and **writes nothing**. Without that
/// guard the empty-slot pass sets `s.item = item` before computing a take
/// of zero, so an item with no stack rule stamped its index across every
/// empty slot as `{ item, count: 0 }` — non-canonical empties, which
/// `world.rs`'s hash reads unconditionally, so two shards that had handled
/// a zero-ceiling item differently would diverge on state a player cannot
/// see. Three of the nine callers guarded it by hand; the other six did
/// not, and `deploy.rs`'s pick-up already documented hitting it.
///
/// `cond` is stamped on **fresh** stacks only (the empty-slot pass) — the
/// condition a mint of this item is born with. A payout, a craft and a
/// loot roll pass `GatherContent::cond_max_of(item)` so a new tool arrives
/// whole (Q3: re-craft IS the repair, so a crafted tool at 0 would repair
/// nothing); a path moving an *existing* stack passes that stack's own
/// `cond`, or looting would mend it. Top-ups never touch it, and only join
/// a stack at the same `cond`: an item that stacks past 1 carries no wear
/// (content rule V7), but a clone's `cond` is its genome, and two genomes
/// are two things to hold.
pub fn inv_add(
    inv: &mut [ItemStack; INV_SLOTS],
    item: u16,
    amount: u16,
    stack_max: u16,
    cond: u16,
) -> u16 {
    inv_add_skinned(inv, item, amount, stack_max, cond, crate::skin::NO_SKIN)
}

/// [`inv_add`] for a mint that wears a skin (`skin.rs`): a finished craft
/// whose job named one. Fresh stacks are stamped with it the way they are
/// stamped with `cond`, and a top-up only ever joins a stack wearing the
/// same skin AND the same `cond`, so two looks never merge into one and
/// neither do two genomes (a clone's genes ride its `cond`, `farm.rs`).
pub fn inv_add_skinned(
    inv: &mut [ItemStack; INV_SLOTS],
    item: u16,
    amount: u16,
    stack_max: u16,
    cond: u16,
    skin: u16,
) -> u16 {
    let stack = ItemStack {
        item,
        count: amount,
        cond,
        skin,
        ..ItemStack::EMPTY
    };
    inv_add_stack(inv, stack, stack_max)
}

/// [`inv_add_skinned`] for a stack that already exists (picked up, looted,
/// given): `stack.count` of it, and everything it carries travels — its
/// condition, its skin and its `data` (a gun's attachments and rounds, a
/// vessel's water). A top-up joins only a stack it [`ItemStack::joins`].
/// Taking the stack whole is the point: built from fields, a path that
/// forgot `data` dropped a gun's scope and magazine and compiled anyway.
pub fn inv_add_stack(inv: &mut [ItemStack; INV_SLOTS], stack: ItemStack, stack_max: u16) -> u16 {
    if stack_max == 0 {
        return 0;
    }
    let amount = stack.count;
    let mut left = amount;
    for s in inv.iter_mut() {
        if left == 0 {
            return amount;
        }
        if s.count > 0 && s.joins(&stack) && s.count < stack_max {
            let take = (stack_max - s.count).min(left);
            s.count += take;
            left -= take;
        }
    }
    for s in inv.iter_mut() {
        if left == 0 {
            return amount;
        }
        if s.count == 0 {
            let take = stack_max.min(left);
            *s = ItemStack {
                count: take,
                ..stack
            };
            left -= take;
        }
    }
    amount - left
}

/// Pay `amount` of `item` into an inventory and put whatever will not fit
/// into `spill` instead of destroying it. Returns what reached the
/// inventory — **not** what was paid, because that return feeds
/// `EV_GATHER`/`EV_CRAFT_DONE`, whose meaning is "this entered your hands"
/// (`backpack.rs`'s loot path pays in the same currency) and a spilled
/// stack did not.
///
/// The spill is an ordinary `[ItemStack; INV_SLOTS]` the caller owns for
/// the tick, which is what lets `gather` and `craft` keep their promise not
/// to own a container store: they name what fell, `world.rs` decides where
/// it lands, exactly as `Swing::Smashed` already splits the barrel's bit
/// from the barrel's loot. A spill that overflows its own 30 slots loses
/// the excess — bounded and stated, though a single tick's payout is at
/// most two item kinds and cannot reach it.
pub fn inv_add_spilling(
    inv: &mut [ItemStack; INV_SLOTS],
    spill: &mut [ItemStack; INV_SLOTS],
    item: u16,
    amount: u16,
    stack_max: u16,
    cond: u16,
) -> u16 {
    inv_add_spilling_skinned(
        inv,
        spill,
        item,
        amount,
        stack_max,
        cond,
        crate::skin::NO_SKIN,
    )
}

/// [`inv_add_spilling`] for a skinned mint: what spills keeps the skin.
pub fn inv_add_spilling_skinned(
    inv: &mut [ItemStack; INV_SLOTS],
    spill: &mut [ItemStack; INV_SLOTS],
    item: u16,
    amount: u16,
    stack_max: u16,
    cond: u16,
    skin: u16,
) -> u16 {
    let stack = ItemStack {
        item,
        count: amount,
        cond,
        skin,
        ..ItemStack::EMPTY
    };
    inv_add_stack_spilling(inv, spill, stack, stack_max)
}

/// [`inv_add_spilling`] for a stack that already exists: what spills keeps
/// everything it carries ([`inv_add_stack`]).
pub fn inv_add_stack_spilling(
    inv: &mut [ItemStack; INV_SLOTS],
    spill: &mut [ItemStack; INV_SLOTS],
    stack: ItemStack,
    stack_max: u16,
) -> u16 {
    let added = inv_add_stack(inv, stack, stack_max);
    if added < stack.count {
        let rest = ItemStack {
            count: stack.count - added,
            ..stack
        };
        inv_add_stack(spill, rest, stack_max);
    }
    added
}

/// [`inv_add_spilling`], sparing slot `spare` while it is empty: what tops
/// up a matching stack does so anywhere, a fresh stack takes the first
/// other empty slot, and only what still has nowhere to go takes `spare`,
/// then the spill. For a payout into the hand that just emptied (a seed
/// left by the last of a meal in the held hotbar slot), so the next click
/// does not do something else with what it finds there. Deterministic, no
/// allocation: the spared slot is masked for the first pass and put back.
pub fn inv_add_spilling_sparing(
    inv: &mut [ItemStack; INV_SLOTS],
    spill: &mut [ItemStack; INV_SLOTS],
    item: u16,
    amount: u16,
    stack_max: u16,
    cond: u16,
    spare: usize,
) -> u16 {
    let masked = spare < INV_SLOTS && inv[spare].count == 0;
    if !masked {
        return inv_add_spilling(inv, spill, item, amount, stack_max, cond);
    }
    let held = inv[spare];
    // A placeholder no payout tops up: no item has this index.
    inv[spare] = ItemStack {
        item: NO_ITEM,
        count: 1,
        ..ItemStack::default()
    };
    let first = inv_add(inv, item, amount, stack_max, cond);
    inv[spare] = held;
    first + inv_add_spilling(inv, spill, item, amount - first, stack_max, cond)
}

/// How long a respawn held back by a base standing over the slot waits
/// before asking again: five minutes at 30 Hz.
pub const RESPAWN_RETRY_TICKS: u64 = 9_000;

/// One slot's life record. `respawn_at == 0` ⇒ standing (damaged, or a
/// sapling growing); nonzero ⇒ harvested until that tick. Absent from the
/// store ⇒ pristine.
#[derive(Clone, Copy, Debug, Default)]
pub struct SlotLife {
    pub cx: u16,
    pub cz: u16,
    pub hits: u16,
    /// What stood here when it was felled (`terrain::Occupant`), so the
    /// respawn knows a tree from a barrel. Zero until it is first felled.
    pub occ: u8,
    pub respawn_at: u64,
    /// A regrowing tree (tree growth v0): the tick it is full-grown by.
    /// Zero when it is not growing.
    pub grown_at: u64,
}

/// The server's "one bit + one timer per slot" (TERRAIN.md §2), stored
/// sparsely: only touched slots occupy an entry. Capacity exceeds the
/// ~14–17 k live slots a seed produces (TERRAIN.md §6), so harvested
/// entries always fit; overflow can only involve standing-damage records,
/// which evict lowest-hits-first (the evicted node heals to pristine —
/// bounded memory priced as forgiveness, never unbounded growth).
///
/// The table is boxed (`crate::boxed_array`): at 32,768 × 16 bytes it is
/// half a MiB, and wasm32's shadow stack is one — CLAUDE.md's trap, and
/// the store that would have been the fourth to find it.
pub struct SlotLives {
    entries: Box<[SlotLife; MAX_SLOT_LIVES]>,
    len: usize,
    /// The tick a growth question is asked at — `World::tick` stamps it
    /// each tick, so a collision query needs no clock of its own. Not sim
    /// state: it is the tick, restated.
    now: u64,
    /// The three ore nodes' unmarked hits (`NodeDef::hits`), stamped beside
    /// `now` so a collision query can read a worn node's stage without the
    /// content table. Not sim state: it is the content, restated.
    ore_hits: [u16; 3],
}

impl SlotLives {
    pub fn new() -> Self {
        Self {
            entries: crate::boxed_array(SlotLife::default()),
            len: 0,
            now: 0,
            ore_hits: [0; 3],
        }
    }

    /// Stamp the ore nodes' hits off the baked content (`World::tick`).
    #[inline]
    pub fn set_ore_hits(&mut self, gc: &GatherContent) {
        self.ore_hits = [gc.nodes[1].hits, gc.nodes[2].hits, gc.nodes[3].hits];
    }

    /// How much of the ore node `o` at this cell still stands, per mille
    /// ([`ORE_STAGE_TOP_PM`]): 1000 for anything whole, felled or not ore.
    pub fn ore_top_pm(&self, cx: u16, cz: u16, o: crate::terrain::Occupant) -> u16 {
        let Some(ni) = node_index(o).filter(|&ni| is_ore(ni)) else {
            return 1000;
        };
        match self.find(cx, cz) {
            Some(e) if e.respawn_at == 0 && e.hits > 0 => {
                let budget = self.ore_hits[ni - 1] as u32 * HIT_UNIT;
                ORE_STAGE_TOP_PM[ore_stage(e.hits as u32, budget) as usize]
            }
            _ => 1000,
        }
    }

    /// Stamp the tick growth is measured at.
    #[inline]
    pub fn set_now(&mut self, tick: u64) {
        self.now = tick;
    }

    /// How much of a TREE slot stands, per mille of its adult size, at
    /// `now` (tree ages v0): 0 felled, a regrowing sapling's share, and for
    /// a tree the store has not felled — untouched, or only struck — the
    /// wild stand's own age ([`wild_pm`]).
    pub fn tree_pm_at(&self, seed: u64, cx: u16, cz: u16, now: u64) -> u16 {
        match self.find(cx, cz) {
            Some(e) if e.respawn_at != 0 => 0,
            Some(e) if e.grown_at != 0 => {
                grow_pm_over(e.grown_at, now, grow_span(e.occ).unwrap_or(TREE_GROW_TICKS))
            }
            _ => wild_pm(seed, cx, cz, now),
        }
    }

    /// [`SlotLives::tree_pm_at`] at the stamped tick.
    #[inline]
    pub fn tree_pm(&self, seed: u64, cx: u16, cz: u16) -> u16 {
        self.tree_pm_at(seed, cx, cz, self.now)
    }

    /// How much of the slot stands, per mille: 0 harvested, a sapling's
    /// share while it regrows, 1000 otherwise.
    pub fn standing_pm(&self, cx: u16, cz: u16) -> u16 {
        match self.find(cx, cz) {
            None => 1000,
            Some(e) if e.respawn_at != 0 => 0,
            Some(e) => grow_pm_over(
                e.grown_at,
                self.now,
                grow_span(e.occ).unwrap_or(TREE_GROW_TICKS),
            ),
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn entries(&self) -> &[SlotLife] {
        &self.entries[..self.len]
    }

    /// Replace the store from a decoded world save. Boot-only
    /// (`worldsave.rs`).
    pub(crate) fn restore(&mut self, recs: &[SlotLife]) {
        self.len = recs.len().min(MAX_SLOT_LIVES);
        self.entries[..self.len].copy_from_slice(&recs[..self.len]);
    }

    pub fn find(&self, cx: u16, cz: u16) -> Option<&SlotLife> {
        self.entries[..self.len]
            .iter()
            .find(|e| e.cx == cx && e.cz == cz)
    }

    fn index_of(&self, cx: u16, cz: u16) -> Option<usize> {
        self.entries[..self.len]
            .iter()
            .position(|e| e.cx == cx && e.cz == cz)
    }

    /// True while the slot is inside its harvested window.
    pub fn is_harvested(&self, cx: u16, cz: u16) -> bool {
        self.find(cx, cz).is_some_and(|e| e.respawn_at != 0)
    }

    /// Entry for `(cx, cz)`, inserting a fresh one if needed. At capacity
    /// the lowest-hits standing entry is evicted; None only when every
    /// entry is harvested (arithmetically unreachable: capacity exceeds
    /// the island's slot count), which refuses the hit.
    fn find_or_insert(&mut self, cx: u16, cz: u16) -> Option<&mut SlotLife> {
        if let Some(i) = self.index_of(cx, cz) {
            return Some(&mut self.entries[i]);
        }
        let at = if self.len < MAX_SLOT_LIVES {
            let i = self.len;
            self.len += 1;
            i
        } else {
            let mut best: Option<usize> = None;
            for (i, e) in self.entries.iter().enumerate() {
                // A growing sapling is never the one evicted: that would
                // stand a full tree up in a stump's place.
                if e.respawn_at == 0
                    && e.grown_at == 0
                    && best.is_none_or(|b| e.hits < self.entries[b].hits)
                {
                    best = Some(i);
                }
            }
            best?
        };
        self.entries[at] = SlotLife {
            cx,
            cz,
            ..SlotLife::default()
        };
        Some(&mut self.entries[at])
    }

    /// Take the slot out of the world until `respawn_at`, as a felled thing
    /// is, and say so (`EV_SLOT_HARVESTED`): an emptied loot crate goes
    /// until its refill (`World::move_item`). False only if the store is
    /// exhausted, which leaves the crate standing.
    pub fn harvest(
        &mut self,
        cx: u16,
        cz: u16,
        occ: Occupant,
        respawn_at: u64,
        events: &mut EventQueue,
    ) -> bool {
        let Some(life) = self.find_or_insert(cx, cz) else {
            return false;
        };
        life.respawn_at = respawn_at;
        life.occ = occ as u8;
        events.push(EV_SLOT_HARVESTED, cell_key(cx, cz), occ as u32, 0);
        true
    }

    /// Release every entry whose respawn tick has arrived, reporting each
    /// via `events` (EV_SLOT_RESPAWNED). Swap-remove keeps the store
    /// dense; the order it produces is deterministic like everything else.
    ///
    /// A tree does not come back whole (tree growth v0), nor does a picked
    /// plant: its timer turns the stump into a sapling (the plant into a
    /// sprout) that stays in the store, growing until `grown_at`, and is
    /// retired then — or kept as a damaged tree if it was hit while it grew.
    /// The event says which: `b` the grown-by tick's low 32 bits and `c` 1
    /// for a sapling, both 0 for anything else.
    pub fn respawn_due(&mut self, tick: u64, events: &mut EventQueue) {
        self.respawn_due_unless(tick, events, &|_, _| false, &|_, _| 0);
    }

    /// [`SlotLives::respawn_due`], holding back any slot `built_over` says a
    /// base now stands on: it stays harvested and asks again after
    /// [`RESPAWN_RETRY_TICKS`]. A tree felled inside a base grew back up
    /// through the floor, and a node could come back inside a wall.
    ///
    /// `wild_until` is the tick the wild stand at a cell is grown by
    /// ([`wild_grown_at`]): a felled young tree's sapling is grown no sooner
    /// (tree ages v0), so it never finishes ahead of the stand and then
    /// shrinks back to the stand's size when its entry is retired.
    pub fn respawn_due_unless(
        &mut self,
        tick: u64,
        events: &mut EventQueue,
        built_over: &dyn Fn(u16, u16) -> bool,
        wild_until: &dyn Fn(u16, u16) -> u64,
    ) {
        let mut i = 0;
        while i < self.len {
            let e = self.entries[i];
            if e.respawn_at != 0 && tick >= e.respawn_at {
                if built_over(e.cx, e.cz) {
                    self.entries[i].respawn_at = tick + RESPAWN_RETRY_TICKS;
                    i += 1;
                    continue;
                }
                if let Some(span) = grow_span(e.occ) {
                    let grown_at = if e.occ == Occupant::Tree as u8 {
                        (tick + span).max(wild_until(e.cx, e.cz))
                    } else {
                        tick + span
                    };
                    self.entries[i] = SlotLife {
                        hits: 0,
                        respawn_at: 0,
                        grown_at,
                        ..e
                    };
                    events.push(
                        crate::world::EV_SLOT_RESPAWNED,
                        cell_key(e.cx, e.cz),
                        grown_at as u32,
                        1,
                    );
                    i += 1;
                } else {
                    events.push(crate::world::EV_SLOT_RESPAWNED, cell_key(e.cx, e.cz), 0, 0);
                    self.len -= 1;
                    self.entries[i] = self.entries[self.len];
                }
            } else if e.grown_at != 0 && tick >= e.grown_at {
                if e.hits == 0 {
                    // Full-grown and untouched: pristine again.
                    self.len -= 1;
                    self.entries[i] = self.entries[self.len];
                } else {
                    self.entries[i].grown_at = 0;
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
    }
}

impl Default for SlotLives {
    fn default() -> Self {
        Self::new()
    }
}

/// Cell coords packed for event args.
#[inline]
pub fn cell_key(cx: u16, cz: u16) -> u32 {
    ((cx as u32) << 16) | cz as u32
}

/// How far the weak-spot mark travels round the node per step, in yaw-LUT
/// entries (256 a turn): 20 + 0..=15, so 28°–49°. Against `WEAK_COS`'s
/// 45° half-sector that is a step or two of footwork per mark, not a walk
/// to the far side. The reference's tree X (Devblog 187): *"the first X
/// appears relative to the first impact position"*, later ones *"rotate
/// less each hit"* and *"will always go in the same direction"*.
pub const MARK_STEP_MIN: u8 = 20;
pub const MARK_STEP_SPAN: u8 = 15;

/// `Player::ws_mark`'s bit naming which way round the mark travels; the
/// low byte is the mark's heading over the yaw LUT.
pub const WS_MARK_CCW: u16 = 1 << 8;

/// The heading half of a `Player::ws_mark`.
#[inline]
pub fn mark8_of(ws_mark: u16) -> u8 {
    ws_mark as u8
}

/// The mark one step on from `ws_mark` (heading | direction bit), for `pid`
/// chasing the node at `(cx, cz)`: the same way round, by a hashed step in
/// the [`MARK_STEP_MIN`] band. Pure, so a replay derives the same chase.
#[inline]
pub fn next_mark(seed: u64, cx: u16, cz: u16, pid: u32, ws_mark: u16) -> u16 {
    let h = cell_hash(seed, cx as i32, cz as i32, CH_WEAK);
    let r = splitmix64(h ^ ((pid as u64) << 16) ^ ws_mark as u64) >> 32;
    let step = MARK_STEP_MIN + (r % (MARK_STEP_SPAN as u64 + 1)) as u8;
    let m = mark8_of(ws_mark);
    let m = if ws_mark & WS_MARK_CCW != 0 {
        m.wrapping_sub(step)
    } else {
        m.wrapping_add(step)
    };
    (ws_mark & WS_MARK_CCW) | m as u16
}

/// The first mark of a chase: one step on from `impact8`, the heading the
/// first blow landed at, in a direction rolled for this chase.
#[inline]
pub fn first_mark(seed: u64, cx: u16, cz: u16, pid: u32, impact8: u8) -> u16 {
    let h = cell_hash(seed, cx as i32, cz as i32, CH_WEAK);
    let r = splitmix64(h ^ ((pid as u64) << 16) ^ (0x1_0000 | impact8 as u64));
    let ccw = if r >> 63 != 0 { WS_MARK_CCW } else { 0 };
    next_mark(seed, cx, cz, pid, ccw | impact8 as u16)
}

/// The cadence gate: does this body swing on this tick, and if so, pay it.
///
/// `gather::swing` used to be this and the whole node pick in one; the pick
/// is `melee::cast` now and this is what was always exactly-once per swing.
/// **The arm moved, and that is a fact about a body other people are
/// drawing.** A player's `EV_SWING` is pushed HERE and nowhere else (an
/// animal's bite pushes its own, in `World::tick`'s bite loop), because these two
/// lines are the cadence gate — the only point in the tree that runs
/// exactly once per swing regardless of what the swing goes on to find.
/// Every consequence — a whiff, a refusal, a body, a smashed barrel, a wall
/// — is downstream of a decision the swinger has already committed to, and
/// a fact that fires only when something was hit is a HIT fact, not a swing
/// fact (`EV_HIT` is unicast to the attacker for exactly that reason).
/// `NOW.md` §0sw: the commonest swing in the game is the one that misses,
/// and it drew nothing on any screen but the swinger's.
pub fn take_swing(tick: u64, events: &mut EventQueue, p: &mut Player) -> bool {
    if p.frame.buttons & BTN_PRIMARY == 0 || tick < p.next_swing {
        return false;
    }
    p.next_swing = tick + SWING_INTERVAL_TICKS;
    events.push(crate::world::EV_SWING, p.id, 0, 0);
    true
}

/// Does the swing this body took land on this tick? Once, on exactly
/// `Player::strike_at`, and only with the slot it was taken with still in
/// hand. A strike whose tick passed with the arm skipped (downed, asleep,
/// dead) is dropped rather than landing late.
pub fn strike_due(tick: u64, p: &mut Player) -> bool {
    if p.strike_at == 0 || tick < p.strike_at {
        return false;
    }
    let due = tick == p.strike_at && p.frame.sel == p.strike_sel;
    p.strike_at = 0;
    p.strike_sel = 0;
    p.strike_favour = 0;
    due
}

/// Land a taken swing on the occupant the ray reached first.
///
/// `hit` is `melee::cast`'s pick — the cell, the slot as the memo resolved
/// it, and where along `ray` the arm met it. Everything from here on is
/// what `gather::swing` always did once it had a target: the barrel comes
/// apart, the tool is checked against the node's table and refused with a
/// reason, the weak-spot chase is judged by where the swinger **stands**
/// (footwork, unchanged and on purpose — `melee.rs`'s header), the budget
/// is spent and paid pro rata, the mark is left, the tool wears, and an
/// exhausted node goes on its timer.
///
/// **A refused node absorbs the swing.** It is in the way — the ray entered
/// it — so the arm stops there exactly as it stops on a boulder, and the
/// wall or the person behind it is not reached. The old `Swing::Refused`
/// hand-on existed because a planar cone could not tell "in the sector"
/// from "in the way"; `tests/melee_aim.rs` holds the new rule from both
/// sides.
///
/// `spill` catches yield the swinger's inventory could not hold. It is the
/// caller's buffer for the tick and this function only writes into it; the
/// caller stands it up as a bag, because gather owns the slot bit and not
/// the container store — the same split `Smashed` already makes.
///
/// `respawn` keys the respawn jitter ([`respawn_seed`]); `seed` the
/// weak-spot marks, which the client predicts.
#[allow(clippy::too_many_arguments)]
pub fn land(
    seed: u64,
    respawn: u64,
    tick: u64,
    gc: &GatherContent,
    lc: &LootContent,
    lives: &mut SlotLives,
    events: &mut EventQueue,
    p: &mut Player,
    spill: &mut [ItemStack; INV_SLOTS],
    hit: &crate::melee::NodeHit,
    ray: &crate::melee::Ray,
    gather_pct: u32,
) -> Swing {
    let px = p.body.qx as f32 * POS_XZ_Q;
    let pz = p.body.qz as f32 * POS_XZ_Q;
    let crate::melee::NodeHit {
        cx, cz, slot, ni, ..
    } = *hit;
    let pos = (slot.x, slot.y, slot.z);
    // Slot→swinger planar offset and its length², for the weak-spot sector:
    // the mark is about where you stand, and a ray does not change that.
    let ox = px - slot.x;
    let oz = pz - slot.z;
    let d2 = ox * ox + oz * oz;

    if smashable(ni).is_some() {
        return smash(lc, respawn, tick, ni, cx, cz, pos, lives, events, p);
    }

    let def = &gc.nodes[ni];
    if def.output == NO_ITEM || def.output as usize >= MAX_ITEM_DEFS {
        return Swing::Absorbed; // inert content (or a table the bake would have refused)
    }
    // What is in hand decides whether this node answers at all, so it is
    // read here rather than beside the payout below.
    //
    // **A dead tool reads as no tool** (Q4, operator 2026-08-15): a stack
    // at condition zero whose item declares a ceiling stays in the hand
    // and stops being a tool, so `yield_for` falls back to the hand row —
    // which on every swung node is 0 since the 2026-08-15 hand-row
    // deletion, so the swing lands in the refusal below and never on the
    // wall behind the node (`Swing::Refused`). The ceiling check is what
    // keeps every non-tool honest: wood is `cond == 0` forever and is
    // still wood in the hand.
    let raw_held = if p.inv[p.frame.sel as usize].count > 0 {
        p.inv[p.frame.sel as usize].item
    } else {
        NO_ITEM
    };
    let held_dead = raw_held != NO_ITEM
        && p.inv[p.frame.sel as usize].cond == 0
        && gc.cond_max_of(raw_held) > 0;
    let held = if held_dead { NO_ITEM } else { raw_held };
    // **A tool this node pays nothing for does not get to destroy it.**
    // Content with no `hand` row bakes `hand_yield: 0` and `yield_for`
    // falls back to it for anything not in the tool table, so from
    // 2026-08-15 a bare fist — or a torch, or a hammer — reads 0 on every
    // swung node (content/gatherables.toml; operator: *"you cant smash
    // trees with ur hans lol u need a rock"*).
    //
    // The refusal has to be HERE, above `find_or_insert`, because the
    // budget spend below is unconditional: without it ten bare-hand swings
    // would exhaust a tree, pay nothing, and put it on a 20–45 min
    // respawn — a griefing hole, and a self-grief hole for anyone who lost
    // their rock. It also keeps the swing out of `SlotLives`, which is a
    // bounded store a free verb must not be able to fill.
    //
    // The refusal is announced (wire v42; it was silent from 2026-08-15
    // to this bump, the dead-button shape `NOW.md` §0eat is about).
    // Re-using `EV_GATHER` with `added = 0` was NOT the cheap way out:
    // that encoding is already spoken for as the spill signal (see the
    // payout comment below), so it would have made one wire fact mean two
    // things. Bounded by the swing cadence — one refusal per
    // `SWING_INTERVAL_TICKS`, never one per tick.
    if def.yield_for(held) == 0 {
        let why = if held_dead {
            REFUSE_G_BROKEN
        } else {
            REFUSE_G_TOOL
        };
        events.push(EV_GATHER_REFUSED, p.id, ((raw_held as u32) << 16) | why, 0);
        // The node is in the way and took the swing as a thunk: the arm goes
        // no further (`Swing`'s doc), and the bark stays clean.
        return Swing::Absorbed;
    }
    let Some(life) = lives.find_or_insert(cx, cz) else {
        return Swing::Absorbed; // store exhausted by harvested entries — refuse the hit
    };
    // The stump pays out of the felled tree's own entry; a grubbed one is
    // not a target (`melee::occupant_cast`), so this is a second fence.
    let stump = ni == STUMP_NODE;
    if stump && (life.respawn_at == 0 || life.hits == STUMP_GRUBBED) {
        return Swing::Absorbed;
    }
    // The weak-spot chase: the first landed hit on a node puts the mark a
    // step round from where that blow struck the skin; it then stays put
    // until a hit lands while standing in its sector, which spends the
    // content's extra budget and moves it one step on, always the same way
    // round. Point-blank has no bearing to judge, so it never marks.
    let ck = cell_key(cx, cz);
    let mut weak_hit = false;
    if p.ws_cell != ck {
        let (ix, iz) = hit
            .skin(ray)
            .map_or((ox, oz), |(x, _, z)| (x - slot.x, z - slot.z));
        let (ix, iz) = if ix * ix + iz * iz > 0.0 {
            (ix, iz)
        } else {
            (ox, oz)
        };
        let impact8 = crate::terrain::bearing_index(ix, iz) as u8;
        p.ws_cell = ck;
        p.ws_mark = first_mark(seed, cx, cz, p.id, impact8);
    } else if def.weak_pct > 0 && d2 > POINT_BLANK_M2 {
        let (wx, wz) = yaw_dir((mark8_of(p.ws_mark) as u16) << 8);
        weak_hit = ox * wx + oz * wz > WEAK_COS * d2.sqrt();
        if weak_hit {
            p.ws_mark = next_mark(seed, cx, cz, p.id, p.ws_mark);
        }
    }

    // Spend the swing's budget against the node's pool. A marked swing
    // takes a bigger bite (`weak_pct`) and is paid pro rata for it, so
    // the node's total never moves and only the swing COUNT falls —
    // `NodeDef::weak_pct` has the reasoning. The last swing takes
    // whatever is left rather than overdrawing, which is what keeps the
    // total exact instead of approximately right.
    // A tree is worth the size it was struck at (tree growth v0, tree ages
    // v0, tree size classes v0): `melee::occupant_cast` hands over the slot
    // grown to its share — a sapling's, a young wild tree's — so its scale
    // is the size class and the age at once. Fewer hits, the same pay per
    // hit, never less than one. The stump has a budget of its own.
    let size = if stump || ni != 0 {
        1000
    } else {
        tree_wood_pm(slot.scale)
    };
    let hits_eff = (def.hits as u32 * size).div_ceil(1000).max(1);
    let budget = hits_eff * HIT_UNIT;
    let want = def.bite_for(held, weak_hit);
    let take = want.min(budget.saturating_sub(life.hits as u32));
    let stage_before = ore_stage(life.hits as u32, budget);
    life.hits += take as u16;
    let spent_after = life.hits as u64;
    let exhausted = life.hits as u32 >= budget;
    let stage = ore_stage(life.hits as u32, budget);
    if is_ore(ni) && !exhausted && stage != stage_before {
        events.push(EV_NODE_STAGE, ck, stage as u32, occupant_of(ni));
    }
    if exhausted && stump {
        life.hits = STUMP_GRUBBED;
    } else if exhausted {
        let jitter = splitmix64(cell_hash(respawn, cx as i32, cz as i32, CH_RESPAWN) ^ tick);
        life.respawn_at = tick + RESPAWN_MIN_TICKS + jitter % RESPAWN_RANGE_TICKS;
        life.grown_at = 0;
        life.occ = occupant_of(ni) as u8;
        // A felled tree leaves its stump standing at a fresh budget.
        if ni == 0 {
            life.hits = 0;
        }
    }

    // **The swing has landed, so it leaves the mark an arrow leaves.**
    // Reached only past the tool refusal and the store insert above, which
    // is what makes it mean "this swing bit the node" rather than "a button
    // was down" — a refused swing scuffs nothing, and `Swing::Refused`
    // already returns before here.
    //
    // `EV_IMPACT` is reused rather than joined by a second event, and that
    // is the whole slice: the fact is *a surface was struck at this point*,
    // which is neither an arrow's fact nor a swing's. It is already
    // broadcast, already carries a quantized point and a surface class, and
    // `render/decal.rs` is already its single reader — so a mark on a tree
    // costs no wire byte, no `PROTO_VER` bump and no client line
    // (`NOW.md` §0mk item 1).
    if let Some((mx, my, mz)) = hit.skin(ray) {
        let qx = crate::fmath::floor_i32(mx / POS_XZ_Q);
        let qy = crate::fmath::floor_i32(my / POS_Y_Q);
        let qz = crate::fmath::floor_i32(mz / POS_XZ_Q);
        events.push(
            crate::world::EV_IMPACT,
            crate::world::impact_a(crate::ranged::SURF_WORLD, crate::ranged::IMPACT_MELEE, qx),
            qz as u32,
            qy as u32,
        );
    }

    // Pay pro rata for the budget spent, less the share this node holds
    // back for whoever finishes it.
    //
    // **Exact by construction, and it has to be.** Paying
    // `floor(per_swing_share)` each swing loses the remainder every time
    // and a node quietly pays less than `hits × per-hit` — the first cut
    // of this lost 3 of 30 on the fixture's stone. So the running total
    // is the difference of two CUMULATIVE floors (drift can never
    // exceed one unit and always closes by the last swing), and the
    // finisher's share is the exact remainder `total − pool` rather than
    // a second independent percentage. The two therefore sum to `total`
    // for any content, divisible by 100 or not.
    //
    // Both halves read the tool in hand on THIS swing, so switching to a
    // better tool for the last hit pays a better finish — the
    // reference's shape too (their HQM comes only off the final strike).
    // A switch mid-node re-bases the schedule, so the cumulative
    // difference is saturating: a worse tool never claws yield back.
    // The Spine's ceiling (`works::KNOB_GATHER_PCT`) scales what a node is
    // worth, inside the same cumulative schedule, so it can never pay a
    // swing twice; 100 is the content's own yield.
    let full = def.yield_for(held) as u64 * gather_pct as u64 / 100;
    let total = full * hits_eff as u64;
    let pool = total * (100 - def.finish_pct as u64) / 100;
    let spent_before = spent_after - take as u64;
    let budget = budget as u64;
    let mut pay = (pool * spent_after / budget).saturating_sub(pool * spent_before / budget);
    if exhausted {
        pay += total - pool;
    }
    let pay = pay.min(u16::MAX as u64) as u16;
    // A full pack no longer eats the swing: what will not fit goes to the
    // spill and `world.rs` drops it where the swinger stands. A fresh
    // stack of the output is minted at the item's own condition ceiling —
    // 0 for every resource, and whole for the fixture items that double
    // as tools (`inv_add`'s `cond` doc).
    let added = inv_add_spilling(
        &mut p.inv,
        spill,
        def.output,
        pay,
        gc.stack_max[def.output as usize],
        gc.cond_max[def.output as usize],
    );
    // **`pay > 0` is what makes `added == 0` mean something.** The cumulative
    // schedule above legitimately pays nothing on some swings — `pool` need
    // not divide `budget`, so a node worth 10 over 20 hits pays on half of
    // them — and an `EV_GATHER` for one of those said "0 units entered your
    // inventory" from a swing that was never owed any. That is the same
    // sentence a FULL PACK produces, so the client could not tell the two
    // apart and correctly showed neither (`client-core`'s `if added > 0`).
    //
    // A swing that paid nothing is not a gather, so it no longer announces
    // itself, and `added == 0` on a surviving `EV_GATHER` now says exactly
    // one thing: it was paid and none of it fit. That is the spill signal,
    // carried on a field the wire already has — see `world.rs`'s doc line.
    // The loot path never needed this (`backpack.rs` skips a `took == 0`
    // slot) and the secondary payout below is already guarded by `sec_pay`.
    if pay > 0 {
        events.push(
            EV_GATHER,
            p.id,
            ((def.output as u32) << 16) | added as u32,
            (pay - added) as u32,
        );
    }
    // The side payout: its own `EV_GATHER`, so the client's toast stack
    // reads `+10 Cloth` *and* `+5 Berries` rather than one line that lies
    // about half of what arrived. Two pushes on a bounded ring, once per
    // landed swing, on the nodes whose content declares one.
    let (sec_item, sec_pay) = def.secondary;
    if sec_item != NO_ITEM && (sec_item as usize) < MAX_ITEM_DEFS && sec_pay > 0 {
        let got = inv_add_spilling(
            &mut p.inv,
            spill,
            sec_item,
            sec_pay,
            gc.stack_max[sec_item as usize],
            gc.cond_max[sec_item as usize],
        );
        events.push(
            EV_GATHER,
            p.id,
            ((sec_item as u32) << 16) | got as u32,
            (sec_pay - got) as u32,
        );
    }
    // **Wear, after the payout, on a landed node hit only** — never on a
    // whiff, a refusal or a smash, because a whiff that wore would put a
    // `SUB_INV` message on the wire on every swing of every player
    // forever. By the node's own rate for this tool (`wear_for` — the
    // (tool, node) table is the wrong-tool predicate), `saturating_sub`
    // so the last point is spent and never owed. The held slot cannot
    // have changed since the read above: nothing between there and here
    // touches `p.inv[p.frame.sel]`'s identity — `inv_add_spilling` tops
    // up and fills, and V7 (condition ⇒ stack of 1) is what guarantees a
    // payout can never merge INTO the held tool's slot.
    let wear = def.wear_for(held);
    if wear > 0 {
        let s = &mut p.inv[p.frame.sel as usize];
        s.cond = s.cond.saturating_sub(wear);
    }
    if exhausted {
        // A grubbed stump is not a harvest — the slot already is one — so
        // it says only that the stump is gone.
        if stump {
            events.push(crate::world::EV_STUMP_GRUBBED, ck, 0, 0);
        } else {
            events.push(EV_SLOT_HARVESTED, ck, occupant_of(ni), 0);
        }
        p.ws_cell = NO_CELL;
        p.ws_mark = 0;
        return Swing::Absorbed;
    }
    if def.weak_pct > 0 {
        let next = mark8_of(p.ws_mark);
        events.push(
            EV_WEAK_MARK,
            p.id,
            ck,
            ((weak_hit as u32) << 8) | next as u32,
        );
    }
    Swing::Absorbed // the node took it
}

/// How far a hand reaches a plant to pick it, metres: the container arm
/// (`backpack::LOOT_REACH_M`), measured from the eye to the nearest point of
/// the plant's swing volume (`melee::swing_volume`, plus the probe). The
/// client's `[E] PICK` prompt casts a ray this long at that same volume, so
/// whatever it offers is inside what this accepts.
pub const PICK_REACH_M: f32 = crate::backpack::LOOT_REACH_M;

/// Pick the [`pickable`] at `(cx, cz)` by hand — a berry bush, hemp, wild
/// corn or pumpkin, a ground pickup — `Command::Pick`, the `E` verb.
///
/// `slot` is what the world's scatter memo says stands in that cell; the
/// cell itself came off the wire and is only a **claim**. Anything that is
/// not a standing [`pickable`] plant, or is out of reach of the picker's
/// eye, does nothing and returns `false`.
///
/// The payout is `land`'s for the plant's row, in one go: the whole node is
/// spent (a plant is `hits = 1`, so one pick exhausts it), the respawn timer
/// is set exactly as `land` sets it, `output` × the hand yield (× hits)
/// goes into the inventory and any `secondary` beside it, both announced
/// with `EV_GATHER`, and `EV_SLOT_HARVESTED` says it is gone. No
/// `EV_IMPACT`, no tool wear, no weak-spot chase: picking is not chopping.
/// What will not fit lands in `spill` for the caller to drain. `respawn`
/// keys the respawn jitter ([`respawn_seed`]).
#[allow(clippy::too_many_arguments)]
pub fn pick(
    respawn: u64,
    tick: u64,
    gc: &GatherContent,
    lives: &mut SlotLives,
    events: &mut EventQueue,
    p: &mut Player,
    spill: &mut [ItemStack; INV_SLOTS],
    cx: u16,
    cz: u16,
    slot: &crate::terrain::Slot,
) -> bool {
    // Picked, or a sprout still growing back: nothing to pick yet.
    if !pickable(slot.occupant) || lives.standing_pm(cx, cz) != 1000 {
        return false;
    }
    // Reach: eye to the nearest point of the plant's (probed) swing volume.
    let (r, top) = crate::melee::slot_swing_volume(slot);
    let rr = r * slot.scale + crate::melee::MELEE_PROBE_M;
    let px = p.body.qx as f32 * POS_XZ_Q;
    let pz = p.body.qz as f32 * POS_XZ_Q;
    let eye = p.body.qy as f32 * POS_Y_Q
        + crate::ranged::eye_mm(p.crouched()) as f32 / crate::ranged::MM_PER_M;
    let (dx, dz) = (slot.x - px, slot.z - pz);
    let planar = ((dx * dx + dz * dz).sqrt() - rr).max(0.0);
    let vertical = (slot.y - eye)
        .max(eye - (slot.y + top * slot.scale))
        .max(0.0);
    if planar * planar + vertical * vertical > PICK_REACH_M * PICK_REACH_M {
        return false;
    }
    let Some(ni) = node_index(slot.occupant) else {
        return false;
    };
    let def = &gc.nodes[ni];
    if def.output == NO_ITEM || def.output as usize >= MAX_ITEM_DEFS || def.hand_yield == 0 {
        return false; // inert content: nothing to pick
    }
    let Some(life) = lives.find_or_insert(cx, cz) else {
        return false;
    };
    let hits = def.hits.max(1);
    let budget = hits as u32 * HIT_UNIT;
    life.hits = budget.min(u16::MAX as u32) as u16;
    let jitter = splitmix64(cell_hash(respawn, cx as i32, cz as i32, CH_RESPAWN) ^ tick);
    life.respawn_at = tick + RESPAWN_MIN_TICKS + jitter % RESPAWN_RANGE_TICKS;
    life.grown_at = 0;
    life.occ = slot.occupant as u8;

    let pay = (def.hand_yield as u32 * hits as u32).min(u16::MAX as u32) as u16;
    let added = inv_add_spilling(
        &mut p.inv,
        spill,
        def.output,
        pay,
        gc.stack_max[def.output as usize],
        gc.cond_max[def.output as usize],
    );
    events.push(
        EV_GATHER,
        p.id,
        ((def.output as u32) << 16) | added as u32,
        (pay - added) as u32,
    );
    let (sec_item, sec_per) = def.secondary;
    if sec_item != NO_ITEM && (sec_item as usize) < MAX_ITEM_DEFS && sec_per > 0 {
        let sec_pay = (sec_per as u32 * hits as u32).min(u16::MAX as u32) as u16;
        let got = inv_add_spilling(
            &mut p.inv,
            spill,
            sec_item,
            sec_pay,
            gc.stack_max[sec_item as usize],
            gc.cond_max[sec_item as usize],
        );
        events.push(
            EV_GATHER,
            p.id,
            ((sec_item as u32) << 16) | got as u32,
            (sec_pay - got) as u32,
        );
    }
    events.push(EV_SLOT_HARVESTED, cell_key(cx, cz), slot.occupant as u32, 0);
    true
}

/// A swing that landed on a barrel slot.
///
/// A barrel is not a node and this is not `NodeDef` with the fields blanked
/// out: no tool row, no hand yield, no weak spot, no payout into the
/// swinger's hands. What it shares with a node is the *bit* — the same
/// `SlotLives` entry, the same jittered respawn window (DECISIONS.md §open
/// "node/barrel respawn 20–45 min" names both), and the same
/// `EV_SLOT_HARVESTED` on the way out, so a client that already hides a
/// felled tree hides a smashed barrel with no wire change at all.
///
/// `respawn` keys the respawn jitter ([`respawn_seed`]).
#[allow(clippy::too_many_arguments)]
fn smash(
    lc: &LootContent,
    respawn: u64,
    tick: u64,
    target: usize,
    cx: u16,
    cz: u16,
    spos: (f32, f32, f32),
    lives: &mut SlotLives,
    events: &mut EventQueue,
    p: &mut Player,
) -> Swing {
    let Some((_, table)) = smashable(target) else {
        return Swing::Absorbed;
    };
    let hits = lc.hits(table);
    if hits == 0 {
        return Swing::Absorbed; // inert loot content: the barrel takes the thunk and stands
    }
    // A barrel has no glint to chase, so aiming at one ends any chase in
    // progress rather than leaving the mark pointed at a cell that pays no
    // bonus.
    p.ws_cell = NO_CELL;
    p.ws_mark = 0;

    let Some(life) = lives.find_or_insert(cx, cz) else {
        return Swing::Absorbed; // store exhausted by harvested entries
    };
    life.hits += 1;
    if life.hits < hits {
        return Swing::Absorbed;
    }
    let jitter = splitmix64(cell_hash(respawn, cx as i32, cz as i32, CH_RESPAWN) ^ tick);
    life.respawn_at = tick + RESPAWN_MIN_TICKS + jitter % RESPAWN_RANGE_TICKS;
    life.occ = occupant_of(target) as u8;
    events.push(EV_SLOT_HARVESTED, cell_key(cx, cz), occupant_of(target), 0);
    Swing::Smashed {
        table: table as u8,
        cx,
        cz,
        qx: quant_xz(spos.0),
        qy: quant_y(spos.1),
        qz: quant_xz(spos.2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tool's own count of unmarked swings empties the node, not one
    /// fewer, and a tool with no row takes the node's `hits`.
    #[test]
    fn a_tool_takes_its_own_count_of_swings() {
        let mut def = NodeDef {
            hits: 10,
            weak_pct: 50,
            ..NodeDef::INERT
        };
        for (k, n) in [50, 30, 20, 15].into_iter().enumerate() {
            def.swings[k] = (k as u16, n);
            let bite = def.bite_for(k as u16, false);
            assert_eq!((10 * HIT_UNIT).div_ceil(bite), u32::from(n));
            assert_eq!(def.bite_for(k as u16, true), bite * 3 / 2);
        }
        assert_eq!(def.bite_for(9, false), HIT_UNIT);
        assert_eq!(def.bite_for(NO_ITEM, true), HIT_UNIT * 3 / 2);
    }

    /// A worn ore node stands at its stage's height, and nothing else does:
    /// not a tree, not a felled node, not a node with no content stamped.
    #[test]
    fn a_worn_ore_node_stands_at_its_stage() {
        use crate::terrain::Occupant;
        let gc = GatherContent::probe_fixture();
        let mut lives = SlotLives::new();
        let budget = gc.nodes[1].hits as u32 * HIT_UNIT;
        lives.find_or_insert(3, 4).unwrap().hits = (budget / 2) as u16;
        assert_eq!(
            lives.ore_top_pm(3, 4, Occupant::StoneNode),
            1000,
            "no content stamped"
        );
        lives.set_ore_hits(&gc);
        assert_eq!(
            lives.ore_top_pm(3, 4, Occupant::StoneNode),
            ORE_STAGE_TOP_PM[ore_stage(budget / 2, budget) as usize]
        );
        assert!(lives.ore_top_pm(3, 4, Occupant::StoneNode) < 1000);
        assert_eq!(lives.ore_top_pm(3, 4, Occupant::Tree), 1000);
        assert_eq!(
            lives.ore_top_pm(9, 9, Occupant::StoneNode),
            1000,
            "untouched"
        );
        lives.find_or_insert(3, 4).unwrap().respawn_at = 7;
        assert_eq!(lives.ore_top_pm(3, 4, Occupant::StoneNode), 1000, "felled");
    }

    #[test]
    fn inv_add_stacks_then_fills_then_loses() {
        let mut inv = [ItemStack::default(); INV_SLOTS];
        assert_eq!(inv_add(&mut inv, 3, 70, 100, 0), 70);
        assert_eq!(inv_add(&mut inv, 3, 70, 100, 0), 70);
        assert_eq!(
            inv[0],
            ItemStack {
                item: 3,
                count: 100,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            }
        );
        assert_eq!(
            inv[1],
            ItemStack {
                item: 3,
                count: 40,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            }
        );
        // Fill every slot, then overflow is lost.
        for s in inv.iter_mut() {
            *s = ItemStack {
                item: 3,
                count: 100,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            };
        }
        assert_eq!(inv_add(&mut inv, 3, 50, 100, 0), 0);
        // A different item can't ride an existing stack.
        inv[4] = ItemStack::default();
        assert_eq!(inv_add(&mut inv, 7, 250, 100, 0), 100);
        assert_eq!(
            inv[4],
            ItemStack {
                item: 7,
                count: 100,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            }
        );
    }

    /// A stack ceiling of zero must add nothing AND write nothing. Before
    /// the guard, the empty-slot pass set `s.item` before computing a take
    /// of zero, so this stamped `{ item: 9, count: 0 }` across all 30
    /// slots — non-canonical empties, which `world.rs`'s state hash reads
    /// unconditionally. Red without the guard: the second assert fails on
    /// `inv[0].item == 9`.
    #[test]
    fn a_ceiling_of_zero_writes_nothing() {
        let mut inv = [ItemStack::default(); INV_SLOTS];
        assert_eq!(
            inv_add(&mut inv, 9, 5, 0, 0),
            0,
            "nothing fits at ceiling 0"
        );
        assert!(
            inv.iter().all(|s| *s == ItemStack::default()),
            "a zero ceiling must leave the inventory canonically empty"
        );
    }

    /// The payout adder hands the remainder to the spill instead of
    /// destroying it, and reports only what reached the hands.
    #[test]
    fn spilling_keeps_what_the_pack_could_not_hold() {
        let mut inv = [ItemStack::default(); INV_SLOTS];
        let mut spill = [ItemStack::default(); INV_SLOTS];
        // One free slot, ceiling 100, paid 250: 100 lands, 150 spills.
        for s in inv.iter_mut() {
            *s = ItemStack {
                item: 3,
                count: 100,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            };
        }
        inv[7] = ItemStack::default();
        assert_eq!(inv_add_spilling(&mut inv, &mut spill, 7, 250, 100, 0), 100);
        assert_eq!(crate::craft::inv_count(&spill, 7), 150, "the rest fell");
        // Nothing spills when it all fits, and the spill is untouched.
        let mut inv2 = [ItemStack::default(); INV_SLOTS];
        let mut spill2 = [ItemStack::default(); INV_SLOTS];
        assert_eq!(inv_add_spilling(&mut inv2, &mut spill2, 4, 30, 100, 0), 30);
        assert!(spill2.iter().all(|s| s.count == 0));
    }

    #[test]
    fn yield_for_falls_back_to_hand() {
        let mut def = NodeDef::INERT;
        def.hand_yield = 5;
        def.tools[0] = (2, 20);
        assert_eq!(def.yield_for(2), 20);
        assert_eq!(def.yield_for(9), 5);
        assert_eq!(def.yield_for(NO_ITEM), 5);
    }

    #[test]
    fn slot_lives_evicts_lowest_hits_standing_only() {
        let mut lives = SlotLives::new();
        // Fill to capacity: one harvested, the rest standing with rising hits.
        // Two coordinates, since the cap outgrew one u16 (4,096 m island).
        for i in 0..MAX_SLOT_LIVES {
            let e = lives
                .find_or_insert((i & 0xFFFF) as u16, 10_000 + (i >> 16) as u16)
                .unwrap();
            e.hits = i.min(60_000) as u16 + 2;
            if i == 0 {
                e.respawn_at = 999; // harvested — never evicted
            }
        }
        assert_eq!(lives.len(), MAX_SLOT_LIVES);
        // Insert past capacity: entry (1,0) has the lowest standing hits.
        let e = lives.find_or_insert(9999, 9999).unwrap();
        assert_eq!((e.cx, e.cz, e.hits), (9999, 9999, 0));
        assert_eq!(lives.len(), MAX_SLOT_LIVES);
        assert!(
            lives.find(1, 10_000).is_none(),
            "standing lowest-hits evicted"
        );
        assert!(
            lives.find(0, 10_000).is_some(),
            "harvested survives eviction"
        );
    }

    #[test]
    fn respawn_due_releases_and_reports() {
        let mut lives = SlotLives::new();
        lives.find_or_insert(5, 6).unwrap().respawn_at = 100;
        lives.find_or_insert(7, 8).unwrap().respawn_at = 200;
        lives.find_or_insert(9, 9).unwrap().hits = 3; // standing: untouched
        let mut ev = EventQueue::default();
        lives.respawn_due(150, &mut ev);
        assert_eq!(lives.len(), 2);
        assert!(lives.find(5, 6).is_none());
        assert!(lives.find(7, 8).is_some());
        assert!(lives.find(9, 9).is_some());
        assert_eq!(ev.len(), 1);
        assert_eq!(ev.entries()[0].a, cell_key(5, 6));
    }

    /// A slot a base stands over is held back — still harvested, asking
    /// again after `RESPAWN_RETRY_TICKS` — and comes back once it is clear.
    #[test]
    fn respawn_waits_while_a_base_stands_over_the_slot() {
        let mut lives = SlotLives::new();
        lives.find_or_insert(5, 6).unwrap().respawn_at = 100;
        let mut ev = EventQueue::default();
        lives.respawn_due_unless(150, &mut ev, &|cx, cz| (cx, cz) == (5, 6), &|_, _| 0);
        assert_eq!(ev.len(), 0, "it grew back under the floor");
        let e = lives.find(5, 6).expect("still harvested");
        assert_eq!(e.respawn_at, 150 + RESPAWN_RETRY_TICKS);
        // Cleared: it comes back on the retry.
        lives.respawn_due_unless(150 + RESPAWN_RETRY_TICKS, &mut ev, &|_, _| false, &|_, _| 0);
        assert_eq!(ev.len(), 1);
        assert!(lives.find(5, 6).is_none());
    }

    /// Tree growth v0's life cycle in the store: a felled tree's timer
    /// sprouts a sapling that keeps its record, anything else comes back
    /// whole, a grown sapling retires, one hit while it grew keeps it as a
    /// damaged tree, and a growing record is never the one evicted.
    #[test]
    fn a_tree_comes_back_a_sapling_and_retires_grown() {
        let mut lives = SlotLives::new();
        for (cx, occ) in [(5, Occupant::Tree), (7, Occupant::BarrelSlot)] {
            let e = lives.find_or_insert(cx, 0).unwrap();
            e.occ = occ as u8;
            e.hits = 4;
            e.respawn_at = 100;
        }
        let mut ev = EventQueue::default();
        lives.respawn_due(100, &mut ev);
        let grown_at = 100 + TREE_GROW_TICKS;
        let got: Vec<_> = ev.entries().iter().map(|e| (e.a, e.b, e.c)).collect();
        assert_eq!(
            got,
            [(cell_key(5, 0), grown_at as u32, 1), (cell_key(7, 0), 0, 0)]
        );
        assert!(lives.find(7, 0).is_none(), "the barrel is back whole");
        let sapling = *lives.find(5, 0).expect("the sapling keeps its record");
        assert_eq!((sapling.hits, sapling.respawn_at), (0, 0));
        assert_eq!(sapling.grown_at, grown_at);
        lives.set_now(100);
        assert!(!lives.is_harvested(5, 0), "a sapling stands");
        assert_eq!(lives.standing_pm(5, 0), SAPLING_PM);

        // Untouched, it retires when grown, silently: the client grows it
        // off the same clock.
        let mut quiet = EventQueue::default();
        lives.respawn_due(grown_at - 1, &mut quiet);
        assert!(lives.find(5, 0).is_some());
        lives.respawn_due(grown_at, &mut quiet);
        assert!(lives.is_empty() && quiet.is_empty());

        // Hit while it grew: grown, it is a damaged tree like any other.
        let e = lives.find_or_insert(5, 0).unwrap();
        e.grown_at = grown_at;
        e.hits = 1;
        lives.respawn_due(grown_at, &mut quiet);
        let damaged = lives.find(5, 0).expect("a hacked sapling stays hacked");
        assert_eq!((damaged.hits, damaged.grown_at), (1, 0));

        // Full, with the sapling holding the fewest hits: it still stays.
        let mut full = SlotLives::new();
        for i in 0..MAX_SLOT_LIVES {
            let e = full
                .find_or_insert((i & 0xFFFF) as u16, 1 + 2 * (i >> 16) as u16)
                .unwrap();
            e.hits = i.min(60_000) as u16 + 1;
            if i == 0 {
                e.hits = 0;
                e.grown_at = 50;
            }
        }
        full.find_or_insert(9999, 9999).unwrap();
        assert!(full.find(0, 1).is_some(), "a growing sapling was evicted");
        assert!(full.find(1, 1).is_none(), "the lowest standing was not");
    }
}
