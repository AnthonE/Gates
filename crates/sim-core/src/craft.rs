//! Craft — the second survival verb (DESIGN.md §2, M1). A craft request
//! names a recipe row baked from `content/recipes.toml`; the sim consumes
//! the inputs at enqueue, runs a per-player job queue on the tick clock,
//! and pays the output into the inventory unit by unit. Pure and
//! fixed-capacity like gather: content reaches it only as the baked
//! `CraftContent` table, the inert `EMPTY` default makes craft a no-op,
//! and `probe_fixture()` is the synthetic table for the parity/replay/
//! alloc gates.
//!
//! Verb rules below are proposed defaults, DECISIONS.md §open ("craft
//! verb v0" row): queue of `CRAFT_QUEUE` jobs · count ≤ `CRAFT_COUNT_MAX`
//! per request · inputs consumed up front for the whole batch · cancel
//! refunds the remaining units' inputs · **an output an inventory can't
//! hold now falls at the crafter's feet** (2026-08-14: `step` spills into
//! the caller's tick buffer and `world.rs` stands a bag up, the same lane
//! gather's yield takes), **and so does a cancel's refund** — the four
//! give-back paths took the same lane later the same day, so nothing in
//! this module destroys items at a full pack any more ·
//! station-gated recipes need a placed station deployable
//! (workbench/furnace archetype, deploy.rs) within `STATION_RADIUS_M` of
//! the crafter at enqueue — enqueue-time only, the reference behavior:
//! walking away never cancels a queue ·
//! **a higher bench crafts faster** (craft rebate v0, operator 2026-09-22):
//! each unit's time is halved per bench rung in reach above the recipe's
//! own, at most [`REBATE_MAX_RUNGS`] times, read when the unit STARTS —
//! the reference's per-task end time, so walking away costs the next unit
//! its bonus and never the one in hand.

use crate::deploy::{DeployContent, Deploys, ARCH_FURNACE};
use crate::gather::{inv_add_spilling, GatherContent, ItemStack};
use crate::limits::{
    CRAFT_COUNT_MAX, CRAFT_QUEUE, INV_SLOTS, MAX_CHARGED, MAX_ITEM_DEFS, MAX_RECIPES,
    MAX_RECIPE_INPUTS,
};
use crate::world::{EventQueue, Player, EV_CRAFT_DONE, EV_CRAFT_REFUSED};

/// Station codes (schema order: CONTENT.md §1
/// `none|workbench1|workbench2|workbench3|furnace`). The three bench
/// codes are **contiguous and equal to their ladder tier** — the tiered
/// check passes `def.station` to `Deploys::bench_near` as the tier
/// itself, and the const block below pins that identity so neither
/// ladder can be reordered alone. The furnace moved 2 → 4 when the
/// ladder landed (bench ladder v0, 2026-08-15); that was a station-field
/// re-code and rode the same `PROTO_VER` turn as the width it forced.
pub const STATION_NONE: u8 = 0;
pub const STATION_WORKBENCH1: u8 = 1;
pub const STATION_WORKBENCH2: u8 = 2;
pub const STATION_WORKBENCH3: u8 = 3;
pub const STATION_FURNACE: u8 = 4;
/// The highest live station, named rather than counted — the wire's
/// encode/decode guards and the domain gate bound against this, so a
/// sixth station is a one-line move here and a loud refusal everywhere
/// it was forgotten.
pub const STATION_MAX: u8 = STATION_FURNACE;

const _: () = {
    // The bench codes ARE the bench tiers (`deploy::bench_tier`): the
    // craft gate hands `def.station` straight to the tier scan, which is
    // only sound while the two ladders are one ladder.
    assert!(crate::deploy::bench_tier(crate::deploy::ARCH_WORKBENCH) == STATION_WORKBENCH1);
    assert!(crate::deploy::bench_tier(crate::deploy::ARCH_WORKBENCH2) == STATION_WORKBENCH2);
    assert!(crate::deploy::bench_tier(crate::deploy::ARCH_WORKBENCH3) == STATION_WORKBENCH3);
};

/// An item's class (`content/items.toml` `class`): the reference craft
/// rail's grouping. The sim never reads it; it rides the item catalog
/// (`ItemRow::class`, wire v102) so a client can group recipes by what they
/// make. `deploy::MATTER_*`'s posture: one ledger here, shared by the
/// content bake and the wire. `CLASS_OTHER` is 0, so a row that has not
/// dripped in yet reads as OTHER rather than as a real class.
pub const CLASS_OTHER: u8 = 0;
pub const CLASS_CONSTRUCTION: u8 = 1;
pub const CLASS_ITEMS: u8 = 2;
pub const CLASS_RESOURCES: u8 = 3;
pub const CLASS_CLOTHING: u8 = 4;
pub const CLASS_TOOLS: u8 = 5;
pub const CLASS_MEDICAL: u8 = 6;
pub const CLASS_WEAPONS: u8 = 7;
pub const CLASS_AMMO: u8 = 8;
pub const CLASS_FOOD: u8 = 9;
/// The highest live `CLASS_*`.
pub const CLASS_MAX: u8 = CLASS_FOOD;

/// How close (planar, meters) a placed station must stand at enqueue —
/// the reference's workbench-proximity read. Proposed default,
/// DECISIONS.md §open ("deployables v0").
pub const STATION_RADIUS_M: f32 = 5.0;

/// How many bench rungs above a recipe's own the craft rebate reaches
/// (craft rebate v0, 2026-09-22). The reference halves a unit one
/// workbench level above its requirement and quarters it two levels up,
/// and stops there — its wiki prints the Workbench's own time as
/// 30 / 15 / 7 / 7 s with no bench and at levels 1, 2 and 3.
pub const REBATE_MAX_RUNGS: u8 = 2;

/// One unit's ticks at a bench `best` rungs strong (the highest workbench
/// rung in reach, 0 for none) — the bench ladder's craft rebate: halved
/// once per rung above the recipe's own, at most [`REBATE_MAX_RUNGS`]
/// times, floored (their 7.5 s prints as 7) and never below one tick.
///
/// A no-station recipe sits on rung 0, so a level-1 bench already halves
/// it; a **furnace** recipe is smelting, not the bench ladder, and pays its
/// full time anywhere. An inert row's zero stays zero.
pub const fn rebated_ticks(ticks: u32, station: u8, best: u8) -> u32 {
    if station == STATION_FURNACE || ticks == 0 {
        return ticks;
    }
    let own = if station <= STATION_WORKBENCH3 {
        station
    } else {
        0
    };
    let over = best.saturating_sub(own);
    let rungs = if over > REBATE_MAX_RUNGS {
        REBATE_MAX_RUNGS
    } else {
        over
    };
    let t = ticks >> rungs as u32;
    if t == 0 {
        1
    } else {
        t
    }
}

/// The head unit's ticks for `p` standing where it stands now: the recipe's
/// own, rebated by the best workbench within [`STATION_RADIUS_M`]. A
/// furnace row never scans, since nothing a bench does can move it.
fn unit_ticks(
    cc: &CraftContent,
    dc: &DeployContent,
    deploys: &Deploys,
    p: &Player,
    recipe: u16,
) -> u32 {
    let def = &cc.recipes[recipe as usize];
    if def.station == STATION_FURNACE || def.ticks == 0 {
        return def.ticks;
    }
    let px = p.body.qx as f32 * crate::movement::POS_XZ_Q;
    let pz = p.body.qz as f32 * crate::movement::POS_XZ_Q;
    rebated_ticks(
        def.ticks,
        def.station,
        deploys.best_bench_near(dc, px, pz, STATION_RADIUS_M),
    )
}

/// Integer refusal reasons (CLAUDE.md wall 3: integer event codes only),
/// carried by EV_CRAFT_REFUSED / the craft-refused wire subtype.
pub const REFUSE_CR_RECIPE: u32 = 0;
pub const REFUSE_CR_COUNT: u32 = 1;
pub const REFUSE_CR_STATION: u32 = 2;
pub const REFUSE_CR_QUEUE_FULL: u32 = 3;
pub const REFUSE_CR_INPUTS: u32 = 4;
/// The recipe is blueprint-gated and this player has not researched it
/// (`research.rs`). Its own reason rather than `REFUSE_CR_RECIPE`, because
/// the two mean opposite things to a player: one says the recipe does not
/// exist, and this says *go find one and take it to a table*.
pub const REFUSE_CR_BLUEPRINT: u32 = 5;
/// A skin the player does not own, that does not fit the item, or an empty
/// slot to put one on (`skin.rs`). One reason for all three, because the
/// fix a player can act on is the same: pick a skin you own for this item.
pub const REFUSE_CR_SKIN: u32 = 6;
/// The recipe needs an unlock no work on the island holds yet (`works.rs`,
/// `ARC.md` F2): a fact about the world, so it is said before anything the
/// crafter could fix themselves.
pub const REFUSE_CR_WORLD: u32 = 7;
/// The output is an unlock's (`skin.rs`, Rust's Frog Boots) and this player
/// does not own it. Nothing at a table or a bench fixes it: it is given.
pub const REFUSE_CR_OWNED: u32 = 8;
/// The highest craft refusal; both ends of the wire refuse anything past it.
/// `CR`, not `C`: `survival.rs`'s consume refusals own `REFUSE_C_*`, and the
/// domain gate scans the prefix crate-wide.
pub const REFUSE_CR_MAX: u32 = REFUSE_CR_OWNED;

/// One baked recipe row. `out_count == 0` ⇒ inert (the empty-table row).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecipeDef {
    /// Item index the craft pays out.
    pub output: u16,
    /// Units paid per completed craft.
    pub out_count: u16,
    /// Ticks one unit takes (content seconds × TICK_HZ; bake keeps this
    /// exact and ≥ 1, so a craft never completes in its enqueue tick).
    pub ticks: u32,
    /// `STATION_*` code. Anything but `STATION_NONE` needs a placed
    /// station deployable near the crafter at enqueue.
    pub station: u8,
    /// Locked behind research: nobody may craft this until they have
    /// learned it (`research.rs`, `Player::known`). A **per-player** gate,
    /// unlike `station`, which is a fact about where you are standing —
    /// so it is checked against the crafter and never against the world.
    pub blueprint: bool,
    /// The world unlock it needs (`works.rs`): a code, bit + 1, and
    /// `works::NO_UNLOCK` for none. A **world** gate, unlike `blueprint`:
    /// it is set for everybody at once when a work lights.
    pub unlock: u8,
    /// Live rows in `inputs`.
    pub n_inputs: u8,
    /// (item index, units per craft) — consumed per unit crafted.
    pub inputs: [(u16, u16); MAX_RECIPE_INPUTS],
}

impl RecipeDef {
    pub const INERT: Self = Self {
        output: 0,
        out_count: 0,
        ticks: 1,
        station: STATION_NONE,
        blueprint: false,
        unlock: 0,
        n_inputs: 0,
        inputs: [(0, 0); MAX_RECIPE_INPUTS],
    };
}

/// The whole craft ruleset the sim knows. Construction input like the
/// gather table: the boot path bakes it from `content/recipes.toml`
/// before the first tick, and the WAL pins the content hash it came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CraftContent {
    pub recipes: [RecipeDef; MAX_RECIPES],
    pub recipe_count: u16,
    /// What mending a worn item from nothing back to whole costs, as a
    /// percent of the recipe that makes it ([`repair_item`], content
    /// `globals.item_repair_cost_pct`). Zero is an unbaked table, and a
    /// repair refuses there rather than mending free.
    pub repair_pct: u16,
    /// The gear no recipe makes that runs on a cell instead ([`ChargeDef`]).
    pub charges: [ChargeDef; MAX_CHARGED],
}

/// A worn item refilled by spending another: strange gear and the Warm Cell.
/// Its condition is its charge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChargeDef {
    pub gear: u16,
    /// What fills it, one a go.
    pub cell: u16,
    /// Condition one of them puts back, hundredths of a point. Zero is an
    /// empty row.
    pub points: u16,
}

impl ChargeDef {
    pub const NONE: Self = Self {
        gear: 0,
        cell: 0,
        points: 0,
    };
}

impl CraftContent {
    /// Inert: no recipe exists, every request refuses. `World::new`
    /// starts here.
    pub const EMPTY: Self = Self {
        recipes: [RecipeDef::INERT; MAX_RECIPES],
        recipe_count: 0,
        repair_pct: 0,
        charges: [ChargeDef::NONE; MAX_CHARGED],
    };

    /// What `item` is refilled by, if it is.
    pub fn charge_of(&self, item: u16) -> Option<ChargeDef> {
        self.charges
            .iter()
            .find(|c| c.points > 0 && c.gear == item)
            .copied()
    }

    /// Synthetic table for the parity/replay/alloc gates, over the gather
    /// probe fixture's 8 items (fixture, not game content). **Row 2 is
    /// both station-gated and blueprint-gated**, so both refusal paths are
    /// inside the gates — and stacked on one row rather than two on
    /// purpose: it proves the checks are ordered rather than merely
    /// present, because a player at a bench without the blueprint must
    /// hear about the blueprint. `ResearchContent::probe_fixture` unlocks
    /// exactly this recipe.
    pub fn probe_fixture() -> Self {
        let mut c = Self::EMPTY;
        c.recipe_count = 3;
        c.repair_pct = 20;
        c.recipes[0] = RecipeDef {
            output: 2,
            out_count: 2,
            ticks: 2,
            station: STATION_NONE,
            blueprint: false,
            unlock: 0,
            n_inputs: 1,
            inputs: [(0, 3), (0, 0), (0, 0), (0, 0)],
        };
        c.recipes[1] = RecipeDef {
            output: 3,
            out_count: 1,
            ticks: 3,
            station: STATION_NONE,
            blueprint: false,
            unlock: 0,
            n_inputs: 2,
            inputs: [(1, 2), (2, 1), (0, 0), (0, 0)],
        };
        c.recipes[2] = RecipeDef {
            output: 4,
            out_count: 1,
            ticks: 1,
            station: STATION_WORKBENCH1,
            blueprint: true,
            unlock: 0,
            n_inputs: 1,
            inputs: [(0, 1), (0, 0), (0, 0), (0, 0)],
        };
        c
    }
}

/// One craft-queue job. Empty ⇔ `remaining == 0`; emptied jobs zero both
/// fields so the state hash stays canonical. The queue is dense: the head
/// lives at index 0 and completion/cancel shift the tail left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CraftJob {
    pub recipe: u16,
    pub remaining: u16,
    /// The skin every unit of this job is minted wearing (`skin.rs`),
    /// checked once at enqueue. `skin::NO_SKIN` for the item's own look.
    pub skin: u16,
}

/// Total units of `item` across the inventory (u32: 30 slots × u16 max
/// overflows u16).
pub fn inv_count(inv: &[ItemStack; INV_SLOTS], item: u16) -> u32 {
    inv_count_whole(inv, item, 0)
}

/// [`inv_count`] over the stacks at condition `ceil` or better: what a
/// craft may spend of an item that carries condition (`ceil` its
/// `cond_max`; 0 counts every stack).
///
/// A recipe's input is whole or it is not an input: the queue keeps no
/// record of the condition it took, so a cancel refunds at the ceiling
/// (`cancel`), and a broken revolver queued into an autoturret came back
/// mended.
pub fn inv_count_whole(inv: &[ItemStack; INV_SLOTS], item: u16, ceil: u16) -> u32 {
    let mut total = 0u32;
    for s in inv.iter() {
        if s.count > 0 && s.item == item && s.cond >= ceil {
            total += s.count as u32;
        }
    }
    total
}

/// The condition a recipe input must be at to be spent: the `ceil` that
/// [`inv_count_whole`] counts at, for an item of this `stack_max` and
/// `cond_max`. **The one statement of the rule**, asked by `enqueue` and by
/// the client's craft panel, so the panel never offers a craft the shard
/// refuses.
///
/// A tool or a weapon spent as an input must be whole, because a cancel
/// refunds at the ceiling: that is an item carrying condition in a stack of
/// one, and the shipped revolver is the only such input (a fired one cannot
/// go into an autoturret). A stackable one exists only in the probe
/// fixtures, which mint, merge and spend it by the count. An unknown row
/// (both 0) counts every stack.
#[inline]
#[must_use]
pub const fn input_ceil(stack_max: u16, cond_max: u16) -> u16 {
    if stack_max == 1 {
        cond_max
    } else {
        0
    }
}

/// Remove `amount` of `item` in slot order, zeroing emptied slots (the
/// canonical empty representation). Returns what was actually removed —
/// callers check availability first, so anything less is defensive.
pub fn inv_take(inv: &mut [ItemStack; INV_SLOTS], item: u16, amount: u32) -> u32 {
    inv_take_whole(inv, item, amount, 0)
}

/// [`inv_take`] from the stacks [`inv_count_whole`] counts.
pub fn inv_take_whole(inv: &mut [ItemStack; INV_SLOTS], item: u16, amount: u32, ceil: u16) -> u32 {
    let mut left = amount;
    for s in inv.iter_mut() {
        if left == 0 {
            break;
        }
        if s.count > 0 && s.item == item && s.cond >= ceil {
            let take = (s.count as u32).min(left);
            s.count -= take as u16;
            left -= take;
            if s.count == 0 {
                *s = ItemStack::default();
            }
        }
    }
    amount - left
}

fn shift_left(jobs: &mut [CraftJob; CRAFT_QUEUE], from: usize) {
    for i in from..CRAFT_QUEUE - 1 {
        jobs[i] = jobs[i + 1];
    }
    jobs[CRAFT_QUEUE - 1] = CraftJob::default();
}

/// Apply one craft request (`Command::Craft`). Refusals are events, not
/// errors — the client hears why. Inputs for the whole batch are consumed
/// here; the head job's first unit starts its timer immediately.
/// `dc`/`deploys` carry the placed stations for the proximity gate.
///
/// `skin` is the look the output is minted wearing (`skin.rs`): Rust's
/// skin picker on the craft menu. It is checked here, once, against the
/// player's owned set, and then rides the job to every unit it pays.
#[allow(clippy::too_many_arguments)]
pub fn enqueue(
    cc: &CraftContent,
    gc: &GatherContent,
    sc: &crate::skin::SkinContent,
    unlocks: u32,
    dc: &DeployContent,
    deploys: &Deploys,
    tick: u64,
    p: &mut Player,
    recipe: u16,
    count: u16,
    skin: u16,
    events: &mut EventQueue,
) {
    if recipe >= cc.recipe_count {
        events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_RECIPE, 0);
        return;
    }
    if count == 0 || count > CRAFT_COUNT_MAX {
        events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_COUNT, 0);
        return;
    }
    let def = &cc.recipes[recipe as usize];
    if def.out_count == 0 || def.output as usize >= MAX_ITEM_DEFS {
        events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_RECIPE, 0);
        return;
    }
    // The blueprint, **before** the station, and the order is a design
    // call rather than an accident. A recipe can be gated by both, and
    // only one of the two refusals is worth a player's attention: a
    // missing station is transient and self-evident (walk to your bench),
    // while a missing blueprint is permanent until you go and do something
    // else entirely. Reporting the station first would send a player who
    // needs a research table back to a workbench they are already
    // standing at, which is the refusal actively misleading them.
    // The world's gate first of all: nothing the crafter can do fixes it
    // except the whole server lighting a work.
    if !crate::works::holds(unlocks, def.unlock) {
        events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_WORLD, 0);
        return;
    }
    if def.blueprint && !crate::research::knows(p.known, recipe) {
        events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_BLUEPRINT, 0);
        return;
    }
    // An unlock's item, beside the blueprint: what fixes it is being given
    // the row, never a station.
    if !sc.may_make(&p.skins, def.output) {
        events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_OWNED, 0);
        return;
    }
    // The skin beside the blueprint, and for its reason: not owning one is
    // fixed somewhere else entirely (the store), so it is said before the
    // station a player could fix by walking.
    if skin != crate::skin::NO_SKIN && !sc.may_wear(&p.skins, skin, def.output) {
        events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_SKIN, 0);
        return;
    }
    if def.station != STATION_NONE {
        let px = p.body.qx as f32 * crate::movement::POS_XZ_Q;
        let pz = p.body.qz as f32 * crate::movement::POS_XZ_Q;
        // The furnace is its own station; the three bench codes are the
        // tier ladder, and a higher bench satisfies a lower recipe —
        // `bench_near`'s ≥, not an archetype equality. Before the ladder
        // this was an if/else whose `else` mapped every non-furnace code
        // to the tier-1 bench, which would have crafted a level-3 recipe
        // at a level-1 bench the day a second tier existed.
        let ok = if def.station == STATION_FURNACE {
            deploys.arch_near(dc, ARCH_FURNACE, px, pz, STATION_RADIUS_M)
        } else {
            deploys.bench_near(dc, def.station, px, pz, STATION_RADIUS_M)
        };
        if !ok {
            events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_STATION, 0);
            return;
        }
    }
    let Some(slot) = p.jobs.iter().position(|j| j.remaining == 0) else {
        events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_QUEUE_FULL, 0);
        return;
    };
    let ceil = |item: u16| input_ceil(gc.stack_max_of(item), gc.cond_max_of(item));
    for &(item, per) in def.inputs.iter().take(def.n_inputs as usize) {
        if inv_count_whole(&p.inv, item, ceil(item)) < per as u32 * count as u32 {
            events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_INPUTS, 0);
            return;
        }
    }
    for &(item, per) in def.inputs.iter().take(def.n_inputs as usize) {
        inv_take_whole(&mut p.inv, item, per as u32 * count as u32, ceil(item));
    }
    p.jobs[slot] = CraftJob {
        recipe,
        remaining: count,
        skin,
    };
    if slot == 0 {
        p.craft_done_at = tick + unit_ticks(cc, dc, deploys, p, recipe) as u64;
    }
}

/// Start the head job's unit timer at `tick`, or clear it if the queue is
/// empty. **The one expression of "when does the head finish"** — it was
/// written out four times (cancel, two branches of `step`, and the restore),
/// and a fifth copy is how a queue ends up armed against a stale clock.
///
/// It is also what makes a saved craft queue restorable at all: the timer
/// is an absolute tick and a restarted shard's clock begins at 0, so a
/// restore re-arms rather than reloads (`persist.rs`).
///
/// A head job whose recipe is past the live table is a content hotfix
/// shrinking the set under a queue; `step` drops that job on its next
/// visit, and arming it with the inert row's span here is harmless — the
/// row exists (`MAX_RECIPES` is the array bound, and both the wire and
/// `PlayerSave::read_le` refuse anything past it).
///
/// **The craft rebate is read here** (craft rebate v0): the unit starting
/// now runs at the best bench standing within reach now. One scan at most,
/// only when a unit starts.
#[inline]
pub fn rearm(cc: &CraftContent, dc: &DeployContent, deploys: &Deploys, tick: u64, p: &mut Player) {
    p.craft_done_at = if p.jobs[0].remaining > 0 {
        tick + unit_ticks(cc, dc, deploys, p, p.jobs[0].recipe) as u64
    } else {
        0
    };
}

/// Apply one cancel (`Command::CraftCancel`, &mut [ItemStack::default(); INV_SLOTS]): refund the remaining units'
/// inputs (the in-progress unit refunds whole) and close the gap. Ignored
/// unless the job at `index` is live and still one of `recipe`: the index
/// was read off a queue the click saw, and a head that finished in between
/// shifted the queue left, so the next job would be refunded instead. A
/// cancel racing a completion is ignored, as a fast-track is (wire v157).
///
/// `spill` is `step`'s buffer and the fall-point is the same — the
/// crafter's feet — because a cancel is the one give-back of the four with
/// no second address even arguable: there is no object in the world to
/// refund *from* (`NOW.md` §0sp2, 2026-08-14).
///
/// **The chunk loop no longer breaks**, and that is the whole fix here. It
/// used to stop at the first chunk that did not fit whole, losing both the
/// short chunk's tail and every chunk after it; a cancel of a large queue
/// at a nearly-full pack could therefore destroy most of a refund and
/// report nothing. Every chunk now lands in the pack or in the spill, so
/// the loop runs to `left == 0` and the only remaining bound is the
/// spill's own `INV_SLOTS`, which `inv_add_spilling` documents.
#[allow(clippy::too_many_arguments)]
pub fn cancel(
    cc: &CraftContent,
    gc: &GatherContent,
    dc: &DeployContent,
    deploys: &Deploys,
    tick: u64,
    p: &mut Player,
    index: u16,
    recipe: u16,
    spill: &mut [ItemStack; INV_SLOTS],
) {
    let index = index as usize;
    if index >= CRAFT_QUEUE || p.jobs[index].remaining == 0 || p.jobs[index].recipe != recipe {
        return;
    }
    let job = p.jobs[index];
    if (job.recipe as usize) < MAX_RECIPES {
        let def = &cc.recipes[job.recipe as usize];
        for &(item, per) in def.inputs.iter().take(def.n_inputs as usize) {
            let refund = per as u32 * job.remaining as u32;
            let mut left = refund;
            while left > 0 {
                let chunk = left.min(u16::MAX as u32) as u16;
                inv_add_spilling(
                    &mut p.inv,
                    spill,
                    item,
                    chunk,
                    gc.stack_max[item as usize],
                    gc.cond_max[item as usize],
                );
                left -= chunk as u32;
            }
        }
    }
    shift_left(&mut p.jobs, index);
    if index == 0 {
        rearm(cc, dc, deploys, tick, p);
    }
}

/// Pull the job at `index` to the head of the queue (`NOW.md` §0cq 7, the
/// reference's `FastTrackTask`): the jobs ahead of it each move back one.
/// Ignored unless that job is still one of `recipe` — the index was read
/// off a queue the click saw, and a queue that moved under it must not
/// promote a stranger. The old head's started unit starts again behind it;
/// its inputs were paid at enqueue, so only the time is lost.
pub fn fast_track(
    cc: &CraftContent,
    dc: &DeployContent,
    deploys: &Deploys,
    tick: u64,
    p: &mut Player,
    index: u16,
    recipe: u16,
) {
    let index = index as usize;
    if index == 0
        || index >= CRAFT_QUEUE
        || p.jobs[index].remaining == 0
        || p.jobs[index].recipe != recipe
    {
        return;
    }
    p.jobs[..=index].rotate_right(1);
    rearm(cc, dc, deploys, tick, p);
}

/// One player's per-tick craft progress: at most one unit completes per
/// tick (recipe ticks are ≥ 1 by bake), paying the output and starting
/// the next unit's — or the next job's — timer.
///
/// `spill` is the caller's tick buffer, the same one `gather::swing`
/// writes: a finished craft whose output does not fit falls at the
/// crafter's feet instead of vanishing, which matters more here than at a
/// node because the ingredients are already spent.
#[allow(clippy::too_many_arguments)]
pub fn step(
    cc: &CraftContent,
    gc: &GatherContent,
    dc: &DeployContent,
    deploys: &Deploys,
    tick: u64,
    p: &mut Player,
    events: &mut EventQueue,
    spill: &mut [ItemStack; INV_SLOTS],
) {
    if p.jobs[0].remaining == 0 || tick < p.craft_done_at {
        return;
    }
    let recipe = p.jobs[0].recipe;
    if recipe >= cc.recipe_count {
        // A table swap shrank the set under a live job (content hotfix):
        // drop the job rather than pay from a stale row.
        shift_left(&mut p.jobs, 0);
        rearm(cc, dc, deploys, tick, p);
        return;
    }
    let def = &cc.recipes[recipe as usize];
    // A crafted tool arrives whole, so the mint at the ceiling is the design
    // and not a convenience — an output minted at 0 would be dead on
    // arrival. A worn one is mended at a bench ([`repair_item`]).
    let added = crate::gather::inv_add_spilling_skinned(
        &mut p.inv,
        spill,
        def.output,
        def.out_count,
        gc.stack_max[def.output as usize],
        gc.cond_max[def.output as usize],
        p.jobs[0].skin,
    );
    events.push(
        EV_CRAFT_DONE,
        p.id,
        ((def.output as u32) << 16) | added as u32,
        (def.out_count - added) as u32,
    );
    p.jobs[0].remaining -= 1;
    if p.jobs[0].remaining == 0 {
        shift_left(&mut p.jobs, 0);
    }
    rearm(cc, dc, deploys, tick, p);
}

/// The bench rung a repair of an item made by `def` needs: the recipe's own
/// rung on the bench ladder, and the first workbench for an item made by
/// hand or at a furnace. Mending is bench work whatever made the thing.
#[inline]
#[must_use]
pub const fn repair_station(def: &RecipeDef) -> u8 {
    if def.station >= STATION_WORKBENCH1 && def.station <= STATION_WORKBENCH3 {
        def.station
    } else {
        STATION_WORKBENCH1
    }
}

/// The recipe a repair of `item` is priced against: the first live row that
/// makes it. `None` for an item no recipe makes (loot only), which can never
/// be repaired.
pub fn repair_recipe(cc: &CraftContent, item: u16) -> Option<u16> {
    let live = (cc.recipe_count as usize).min(MAX_RECIPES);
    cc.recipes[..live]
        .iter()
        .position(|d| d.out_count > 0 && d.output == item)
        .map(|i| i as u16)
}

/// What mending a stack of `count` made by `def` from `cond` back to
/// `cond_max` costs: one `(item, units)` per input row, written into `out`,
/// and the count returned. **The one price**: [`repair_item`] checks and
/// takes exactly these rows, and the client's item card quotes them.
///
/// Each row is its recipe units × the condition missing × `pct`, over the
/// full condition × 100 × the units a craft pays, rounded up, so a worn item
/// never mends free. `u64` for `build::repair_units`' reason. Zero rows means
/// nothing is for sale: whole, an item that does not wear, or an unbaked
/// table (`pct == 0`).
pub fn repair_cost(
    def: &RecipeDef,
    cond: u16,
    cond_max: u16,
    count: u16,
    pct: u16,
    out: &mut [(u16, u32); MAX_RECIPE_INPUTS],
) -> usize {
    let missing = cond_max.saturating_sub(cond);
    if missing == 0 || pct == 0 || count == 0 || def.out_count == 0 {
        return 0;
    }
    let den = cond_max as u64 * 100 * def.out_count as u64;
    let n = (def.n_inputs as usize).min(MAX_RECIPE_INPUTS);
    for (slot, &(item, units)) in out.iter_mut().zip(def.inputs.iter()).take(n) {
        let num = units as u64 * missing as u64 * pct as u64 * count as u64;
        let owed = if units == 0 {
            0
        } else {
            num.div_ceil(den).max(1)
        };
        *slot = (item, owed.min(u32::MAX as u64) as u32);
    }
    n
}

/// Mend the worn item in inventory `slot` back to whole at a workbench, for
/// a share of the recipe that makes it (`Command::RepairItem`, Rust's repair
/// bench, on the workbench we already ship: `NOW.md` §0dur 3).
///
/// The checks run in [`enqueue`]'s order. Not a repairable thing at all (an
/// empty slot, an item that does not wear or is already whole, no recipe
/// makes it, an unbaked table) is `REFUSE_CR_RECIPE`; then the blueprint,
/// then the bench (the recipe's own rung, [`repair_station`]), then the
/// inputs — every one counted before any is taken, so a refusal spends
/// nothing. Skin, count and a gun's data stay. Condition comes back to the
/// item's full ceiling: Rust also lowers that ceiling on each repair, which
/// needs a per-stack field we do not have. A success says nothing of its
/// own, `skin::reskin`'s way: the inventory diff carries the new condition.
///
/// Gear that runs on a cell ([`ChargeDef`]) is refilled here instead, by
/// spending one from the pack: no bench, no blueprint, and no more than its
/// ceiling.
#[allow(clippy::too_many_arguments)]
pub fn repair_item(
    cc: &CraftContent,
    gc: &GatherContent,
    dc: &DeployContent,
    deploys: &Deploys,
    p: &mut Player,
    slot: u8,
    events: &mut EventQueue,
) {
    let s = slot as usize;
    if s >= INV_SLOTS || p.inv[s].count == 0 {
        events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_RECIPE, 0);
        return;
    }
    let stack = p.inv[s];
    let cond_max = gc.cond_max_of(stack.item);
    if cond_max == 0 || stack.cond >= cond_max || cc.repair_pct == 0 {
        events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_RECIPE, 0);
        return;
    }
    if let Some(c) = cc.charge_of(stack.item) {
        if inv_count(&p.inv, c.cell) == 0 {
            events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_INPUTS, 0);
            return;
        }
        inv_take(&mut p.inv, c.cell, 1);
        p.inv[s].cond = stack.cond.saturating_add(c.points).min(cond_max);
        return;
    }
    let Some(recipe) = repair_recipe(cc, stack.item) else {
        events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_RECIPE, 0);
        return;
    };
    let def = &cc.recipes[recipe as usize];
    if def.blueprint && !crate::research::knows(p.known, recipe) {
        events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_BLUEPRINT, 0);
        return;
    }
    let px = p.body.qx as f32 * crate::movement::POS_XZ_Q;
    let pz = p.body.qz as f32 * crate::movement::POS_XZ_Q;
    if !deploys.bench_near(dc, repair_station(def), px, pz, STATION_RADIUS_M) {
        events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_STATION, 0);
        return;
    }
    let mut cost = [(0u16, 0u32); MAX_RECIPE_INPUTS];
    let n = repair_cost(
        def,
        stack.cond,
        cond_max,
        stack.count,
        cc.repair_pct,
        &mut cost,
    );
    if n == 0 {
        events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_RECIPE, 0);
        return;
    }
    let ceil = |item: u16| input_ceil(gc.stack_max_of(item), gc.cond_max_of(item));
    for &(item, units) in &cost[..n] {
        if inv_count_whole(&p.inv, item, ceil(item)) < units {
            events.push(EV_CRAFT_REFUSED, p.id, REFUSE_CR_INPUTS, 0);
            return;
        }
    }
    for &(item, units) in &cost[..n] {
        inv_take_whole(&mut p.inv, item, units, ceil(item));
    }
    // A worn stack of one is never spent as an input (`input_ceil` asks for
    // whole), so the take above cannot have reached it; the check is for a
    // fixture's stackable wearing item, which could be its own input.
    if p.inv[s].count > 0 && p.inv[s].item == stack.item {
        p.inv[s].cond = cond_max;
    }
}

#[cfg(test)]
mod tests {
    const SK: crate::skin::SkinContent = crate::skin::SkinContent::EMPTY;

    /// The solved authored sites for a test's seed. `craft.rs` declares its
    /// `SEED` per case rather than per module, so this takes one.
    fn hv(seed: u64) -> crate::terrain::Haven {
        crate::terrain::haven(seed)
    }
    use super::*;
    use crate::gather::NO_CELL;
    use crate::input::InputFrame;
    use crate::movement::Body;

    /// `step` for the cases where the crafter's pack has room. Asserts the
    /// spill stayed empty, so a future change that starts dropping a
    /// craftable on the ground when it did not have to reddens the whole
    /// existing suite rather than passing under it.
    fn step_nospill(
        cc: &CraftContent,
        gc: &GatherContent,
        tick: u64,
        p: &mut Player,
        events: &mut EventQueue,
    ) {
        let mut spill = [ItemStack::default(); INV_SLOTS];
        step(
            cc,
            gc,
            &DeployContent::EMPTY,
            &Deploys::new(),
            tick,
            p,
            events,
            &mut spill,
        );
        assert!(
            spill.iter().all(|s| s.count == 0),
            "nothing should have spilled at tick {tick}"
        );
    }

    fn player(inv0: &[(u16, u16)]) -> Player {
        let mut p = Player {
            id: 7,
            active: true,
            body: Body::default(),
            frame: InputFrame::default(),
            inv: [ItemStack::default(); INV_SLOTS],
            next_swing: 0,
            ws_cell: NO_CELL,
            ws_mark: 0,
            jobs: [CraftJob::default(); CRAFT_QUEUE],
            craft_done_at: 0,
            hp: 0,
            ..Player::default()
        };
        for (i, &(item, count)) in inv0.iter().enumerate() {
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

    fn fixture() -> (CraftContent, GatherContent) {
        (
            CraftContent::probe_fixture(),
            GatherContent::probe_fixture(),
        )
    }

    /// A catalog of one skin, catalog id 7, fitting item 3 — recipe 1's
    /// output in the probe fixture.
    fn one_skin() -> crate::skin::SkinContent {
        let mut sc = crate::skin::SkinContent::EMPTY;
        sc.defs[0] = crate::skin::SkinDef {
            catalog: 7,
            covers: 3,
            unlock: false,
        };
        sc.count = 1;
        sc
    }

    /// Rust's craft-menu skin picker: a skin you do not own refuses the
    /// craft before anything is spent, and one you do rides the job to the
    /// item it mints.
    #[test]
    fn a_skinned_craft_needs_the_skin_and_mints_wearing_it() {
        let (cc, gc) = fixture();
        let sc = one_skin();
        let dc = DeployContent::EMPTY;
        let nod = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player(&[(1, 2), (2, 1)]);

        enqueue(&cc, &gc, &sc, 0, &dc, &nod, 10, &mut p, 1, 1, 7, &mut ev);
        assert_eq!(ev.entries()[0].code, EV_CRAFT_REFUSED);
        assert_eq!(ev.entries()[0].b, REFUSE_CR_SKIN, "not owned");
        assert_eq!(p.jobs[0].remaining, 0, "nothing queued");
        assert_eq!(inv_count(&p.inv, 1), 2, "nothing spent");

        // Owned, but the skin does not fit this recipe's output.
        p.skins.insert(0);
        let mut ev = EventQueue::default();
        enqueue(&cc, &gc, &sc, 0, &dc, &nod, 10, &mut p, 0, 1, 7, &mut ev);
        assert_eq!(ev.entries()[0].b, REFUSE_CR_SKIN, "item 2 is not item 3");

        let mut ev = EventQueue::default();
        enqueue(&cc, &gc, &sc, 0, &dc, &nod, 10, &mut p, 1, 1, 7, &mut ev);
        assert_eq!(ev.len(), 0, "owned and fitting: queued");
        assert_eq!(p.jobs[0].skin, 7);
        step_nospill(&cc, &gc, p.craft_done_at, &mut p, &mut ev);
        let made = p.inv.iter().find(|s| s.item == 3).expect("minted");
        assert_eq!(made.skin, 7, "the item wears the job's skin");
        assert_eq!(p.jobs[0].remaining, 0);
    }

    /// Rust's Frog Boots: an unlock row's item is crafted only by a player
    /// who owns the row, and a refusal spends nothing.
    #[test]
    fn an_unlocks_item_is_made_only_by_its_owners() {
        let (cc, gc) = fixture();
        let mut sc = one_skin();
        sc.defs[0].unlock = true;
        let dc = DeployContent::EMPTY;
        let nod = Deploys::new();
        let mut p = player(&[(1, 2), (2, 1)]);

        let mut ev = EventQueue::default();
        enqueue(&cc, &gc, &sc, 0, &dc, &nod, 10, &mut p, 1, 1, 0, &mut ev);
        assert_eq!(ev.entries()[0].code, EV_CRAFT_REFUSED);
        assert_eq!(ev.entries()[0].b, REFUSE_CR_OWNED, "not given the row");
        assert_eq!(p.jobs[0].remaining, 0, "nothing queued");
        assert_eq!(inv_count(&p.inv, 1), 2, "nothing spent");

        p.skins.insert(0);
        let mut ev = EventQueue::default();
        enqueue(&cc, &gc, &sc, 0, &dc, &nod, 10, &mut p, 1, 1, 0, &mut ev);
        assert_eq!(ev.len(), 0, "owned: queued");
        step_nospill(&cc, &gc, p.craft_done_at, &mut p, &mut ev);
        let made = p.inv.iter().find(|s| s.item == 3).expect("made");
        assert_eq!(made.skin, 0, "an unlock is not worn");
    }

    /// Rust's repair bench: a skin goes on, or comes off, at a bench.
    #[test]
    fn reskin_puts_a_skin_on_and_takes_it_off_at_a_bench() {
        use crate::build::{BuildContent, Pieces, LOC_PLANE};
        use crate::skin::{reskin, NO_SKIN};

        // Item 4 wears it here: item 3 is the fixture's workbench, which the
        // bench placement below spends.
        let mut sc = one_skin();
        sc.defs[0].covers = 4;
        let dc = crate::deploy::DeployContent::probe_fixture();
        let mut benches = Deploys::new();
        let mut ev = EventQueue::default();
        const SEED: u64 = 20260731;
        let mut p = player(&[(4, 1), (3, 1), (0, 10)]);
        p.body = Body::at(SEED, &hv(SEED), 2048.0, 2048.0);

        // Owned, but no bench in reach: the station refusal.
        p.skins.insert(0);
        reskin(&sc, &dc, &Deploys::new(), &mut p, 0, 7, &mut ev);
        assert_eq!(ev.entries()[0].b, REFUSE_CR_STATION);
        assert_eq!(p.inv[0].skin, NO_SKIN);

        crate::deploy::place_deploy(
            SEED,
            &hv(SEED),
            &dc,
            &BuildContent::probe_fixture(),
            &mut Pieces::new(),
            &mut benches,
            &mut p,
            0,
            1, // fixture row 1: the workbench
            682,
            682,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(
            ev.entries()[ev.len() - 1].code,
            crate::world::EV_DEPLOY_PLACED
        );

        let mut ev = EventQueue::default();
        reskin(&sc, &dc, &benches, &mut p, 0, 7, &mut ev);
        assert_eq!(ev.len(), 0);
        assert_eq!(p.inv[0].skin, 7, "on");

        // Not owned any more: it cannot go back on, and the one on the item
        // stays — ownership is asked where a skin goes on, never after.
        p.skins = crate::skin::SkinSet::EMPTY;
        reskin(&sc, &dc, &benches, &mut p, 0, NO_SKIN, &mut ev);
        assert_eq!(p.inv[0].skin, NO_SKIN, "taking it off needs no ownership");
        reskin(&sc, &dc, &benches, &mut p, 0, 7, &mut ev);
        assert_eq!(ev.entries()[0].b, REFUSE_CR_SKIN);
        assert_eq!(p.inv[0].skin, NO_SKIN);

        // An empty slot and a slot past the pack are refusals, not panics.
        let mut ev = EventQueue::default();
        reskin(&sc, &dc, &benches, &mut p, 5, NO_SKIN, &mut ev);
        reskin(&sc, &dc, &benches, &mut p, 200, NO_SKIN, &mut ev);
        assert_eq!(ev.len(), 2);
        assert!(ev.entries().iter().all(|e| e.b == REFUSE_CR_SKIN));
    }

    /// A player standing at a placed fixture workbench (deploy row 1, item 3)
    /// with `inv0` in the pack, and the store holding the bench — the
    /// re-skin test's bench.
    fn at_a_bench(inv0: &[(u16, u16)]) -> (Player, Deploys) {
        use crate::build::{BuildContent, Pieces, LOC_PLANE};
        const SEED: u64 = 20260731;
        let mut p = player(inv0);
        let spare = p.inv.iter().position(|s| s.count == 0).expect("room");
        p.inv[spare] = ItemStack {
            item: 3,
            count: 1,
            ..ItemStack::EMPTY
        };
        p.body = Body::at(SEED, &hv(SEED), 2048.0, 2048.0);
        let mut benches = Deploys::new();
        let mut ev = EventQueue::default();
        crate::deploy::place_deploy(
            SEED,
            &hv(SEED),
            &DeployContent::probe_fixture(),
            &BuildContent::probe_fixture(),
            &mut Pieces::new(),
            &mut benches,
            &mut p,
            0,
            1,
            682,
            682,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(
            ev.entries()[ev.len() - 1].code,
            crate::world::EV_DEPLOY_PLACED
        );
        (p, benches)
    }

    /// The repair fixture: item 2 is a tool (a stack of one, condition
    /// 1000) that recipe 0 makes, one at a time, from 25 of item 0 and 7 of
    /// item 1; item 4 (recipe 2, a blueprint at a level-1 bench) wears too.
    fn repair_fixture() -> (CraftContent, GatherContent) {
        let (mut cc, mut gc) = fixture();
        cc.recipes[0].out_count = 1;
        cc.recipes[0].n_inputs = 2;
        cc.recipes[0].inputs = [(0, 25), (1, 7), (0, 0), (0, 0)];
        gc.stack_max[2] = 1;
        gc.cond_max[2] = 1000;
        gc.stack_max[4] = 1;
        gc.cond_max[4] = 300;
        (cc, gc)
    }

    fn worn(item: u16, cond: u16) -> ItemStack {
        ItemStack {
            item,
            count: 1,
            cond,
            skin: 7,
            ..ItemStack::EMPTY
        }
    }

    /// Rust's repair bench on our workbench: a half-worn tool pays the
    /// rounded-up half of 20% of each input and comes back whole, wearing
    /// its skin; a whole one is refused and nothing is taken.
    #[test]
    fn a_worn_tool_is_mended_at_a_bench_for_a_share_of_its_recipe() {
        let (cc, gc) = repair_fixture();
        let dc = DeployContent::probe_fixture();
        let (mut p, benches) = at_a_bench(&[(0, 40), (1, 10)]);
        p.inv[5] = worn(2, 500);
        let mut ev = EventQueue::default();
        repair_item(&cc, &gc, &dc, &benches, &mut p, 5, &mut ev);
        assert!(ev.is_empty(), "mended: {:?}", ev.entries());
        assert_eq!(p.inv[5], worn(2, 1000), "whole, skin and count kept");
        // 25 × 500 × 20 / (1000 × 100) = 2.5 → 3; 7 × 0.1 = 0.7 → 1.
        assert_eq!((inv_count(&p.inv, 0), inv_count(&p.inv, 1)), (37, 9));

        repair_item(&cc, &gc, &dc, &benches, &mut p, 5, &mut ev);
        assert_eq!(
            (ev.entries()[0].code, ev.entries()[0].b),
            (EV_CRAFT_REFUSED, REFUSE_CR_RECIPE)
        );
        assert_eq!(
            (inv_count(&p.inv, 0), inv_count(&p.inv, 1)),
            (37, 9),
            "nothing taken"
        );
    }

    /// Gear that runs on a cell takes exactly one a go, no bench and no
    /// blueprint, up to its ceiling and never past it, keeping its skin; whole
    /// it takes none, and with none in the pack it says it is short.
    #[test]
    fn a_cell_refills_what_no_recipe_makes() {
        let (mut cc, gc) = repair_fixture();
        // Item 0 wears and nothing makes it; item 1 fills three-fifths of it.
        let gc = GatherContent {
            cond_max: {
                let mut c = gc.cond_max;
                c[0] = 1000;
                c
            },
            ..gc
        };
        cc.charges[1] = ChargeDef {
            gear: 0,
            cell: 1,
            points: 600,
        };
        let dc = DeployContent::probe_fixture();
        let mut p = player(&[(4, 1), (1, 3)]);
        p.inv[5] = worn(0, 0);
        let go = |p: &mut Player| {
            let mut ev = EventQueue::default();
            repair_item(&cc, &gc, &dc, &Deploys::new(), p, 5, &mut ev);
            ev.entries().first().map(|e| (e.code, e.b))
        };
        assert_eq!(go(&mut p), None);
        assert_eq!((p.inv[5], inv_count(&p.inv, 1)), (worn(0, 600), 2));
        assert_eq!(go(&mut p), None);
        assert_eq!((p.inv[5], inv_count(&p.inv, 1)), (worn(0, 1000), 1));
        assert_eq!(go(&mut p), Some((EV_CRAFT_REFUSED, REFUSE_CR_RECIPE)));
        assert_eq!(inv_count(&p.inv, 1), 1, "a cell spent on a whole one");
        p.inv[5].cond = 999;
        assert_eq!(go(&mut p), None);
        p.inv[5].cond = 10;
        assert_eq!(go(&mut p), Some((EV_CRAFT_REFUSED, REFUSE_CR_INPUTS)));
        assert_eq!(p.inv[5].cond, 10);
    }

    /// Each refusal, in `enqueue`'s order, spends nothing: no bench, a
    /// blueprint not learned, a short pack, an unbaked table, an item no
    /// recipe makes, one that does not wear, and an empty or forged slot.
    #[test]
    fn a_refused_repair_spends_nothing_and_says_why() {
        let (cc, gc) = repair_fixture();
        let dc = DeployContent::probe_fixture();
        let refused = |cc: &CraftContent, deploys: &Deploys, p: &mut Player, slot: u8| {
            let before = p.inv;
            let mut ev = EventQueue::default();
            repair_item(cc, &gc, &dc, deploys, p, slot, &mut ev);
            assert_eq!(p.inv, before, "a refusal spends nothing");
            assert_eq!(ev.len(), 1);
            assert_eq!(ev.entries()[0].code, EV_CRAFT_REFUSED);
            ev.entries()[0].b
        };
        let (mut p, benches) = at_a_bench(&[(0, 40), (1, 10)]);
        p.inv[5] = worn(2, 0);
        assert_eq!(refused(&cc, &Deploys::new(), &mut p, 5), REFUSE_CR_STATION);

        // Recipe 2 is a blueprint: at the bench, unlearned, it is refused
        // for that; learned, it mends.
        p.inv[6] = worn(4, 100);
        assert_eq!(refused(&cc, &benches, &mut p, 6), REFUSE_CR_BLUEPRINT);
        p.known |= 1 << 2;
        let mut ev = EventQueue::default();
        repair_item(&cc, &gc, &dc, &benches, &mut p, 6, &mut ev);
        assert!(ev.is_empty());
        assert_eq!(p.inv[6].cond, 300);

        // Three of item 0 a broken tool wants five of: nothing is taken.
        let (mut p, benches) = at_a_bench(&[(0, 3), (1, 10)]);
        p.inv[5] = worn(2, 0);
        assert_eq!(refused(&cc, &benches, &mut p, 5), REFUSE_CR_INPUTS);

        let mut unbaked = cc;
        unbaked.repair_pct = 0;
        p.inv[0].count = 40;
        assert_eq!(refused(&unbaked, &benches, &mut p, 5), REFUSE_CR_RECIPE);
        // Item 0 wears, but no recipe makes it: loot only.
        p.inv[7] = ItemStack {
            item: 0,
            count: 1,
            cond: 10,
            ..ItemStack::EMPTY
        };
        assert_eq!(refused(&cc, &benches, &mut p, 7), REFUSE_CR_RECIPE);
        // Item 3 has a recipe and does not wear.
        p.inv[8] = worn(3, 0);
        assert_eq!(refused(&cc, &benches, &mut p, 8), REFUSE_CR_RECIPE);
        assert_eq!(refused(&cc, &benches, &mut p, 20), REFUSE_CR_RECIPE);
        assert_eq!(refused(&cc, &benches, &mut p, 200), REFUSE_CR_RECIPE);
    }

    /// A broken gun refuses for good (`CombatContent::broken`); mended, it
    /// is a gun again.
    #[test]
    fn a_broken_gun_mended_is_not_broken() {
        let (cc, gc) = repair_fixture();
        let mut combat = crate::combat::CombatContent::EMPTY;
        combat.cond_max[2] = 1000;
        let dc = DeployContent::probe_fixture();
        let (mut p, benches) = at_a_bench(&[(0, 40), (1, 10)]);
        p.inv[5] = worn(2, 0);
        assert!(combat.broken(p.inv[5]));
        let mut ev = EventQueue::default();
        repair_item(&cc, &gc, &dc, &benches, &mut p, 5, &mut ev);
        assert!(ev.is_empty());
        assert!(!combat.broken(p.inv[5]));
        // From nothing: the whole 20%, 5 and 2 (1.4 rounded up).
        assert_eq!((inv_count(&p.inv, 0), inv_count(&p.inv, 1)), (35, 8));
    }

    /// The price never falls as the wear grows, is never zero for a worn
    /// item, and is nothing for a whole one.
    #[test]
    fn the_repair_price_grows_with_the_wear_and_is_never_free() {
        let (cc, _) = repair_fixture();
        let def = &cc.recipes[0];
        let mut out = [(0u16, 0u32); MAX_RECIPE_INPUTS];
        assert_eq!(repair_cost(def, 1000, 1000, 1, 20, &mut out), 0, "whole");
        assert_eq!(repair_cost(def, 0, 1000, 1, 0, &mut out), 0, "unbaked");
        let mut last = [0u32; 2];
        for cond in (0..1000).rev() {
            assert_eq!(repair_cost(def, cond, 1000, 1, 20, &mut out), 2);
            for (i, &(item, units)) in out[..2].iter().enumerate() {
                assert_eq!(item, def.inputs[i].0);
                assert!(units >= 1, "free at cond {cond}");
                assert!(units >= last[i], "cheaper at cond {cond}");
                last[i] = units;
            }
        }
        assert_eq!(last, [5, 2], "from nothing: 20% of 25 and of 7, rounded up");
    }

    /// The move verb carries a skin, and two looks of one item never merge.
    #[test]
    fn a_skin_travels_with_its_item_through_a_move() {
        use crate::inventory::{plan_move, resolve, MovePlan};
        let skinned = ItemStack {
            item: 3,
            count: 1,
            cond: 0,
            skin: 7,
            ..ItemStack::EMPTY
        };
        let plan = plan_move(1, skinned, ItemStack::default(), 1).expect("into empty");
        let (src, dst) = resolve(plan, skinned, ItemStack::default());
        assert_eq!(src, ItemStack::default(), "the source empties canonically");
        assert_eq!(dst, skinned, "the skin arrived with the item");

        // Same item, different skin, a ladder with room: a swap, not a merge.
        let plain = ItemStack { skin: 0, ..skinned };
        assert_eq!(plan_move(5, skinned, plain, 1), Ok(MovePlan::Swap));
    }

    #[test]
    fn inv_take_spans_stacks_and_zeroes_empties() {
        let mut p = player(&[(0, 3), (1, 5), (0, 4)]);
        assert_eq!(inv_count(&p.inv, 0), 7);
        assert_eq!(inv_take(&mut p.inv, 0, 5), 5);
        assert_eq!(p.inv[0], ItemStack::default(), "emptied slot zeroes");
        assert_eq!(
            p.inv[2],
            ItemStack {
                item: 0,
                count: 2,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            }
        );
        assert_eq!(inv_count(&p.inv, 0), 2);
        assert_eq!(inv_take(&mut p.inv, 0, 9), 2, "partial take reports");
    }

    /// A worn input is not an input (exploit sweep 2026-10): the queue
    /// keeps no record of the condition it took and a cancel refunds at the
    /// ceiling, so a broken revolver queued into an autoturret and
    /// cancelled came back mended. Only whole stacks are spent; a worn one
    /// is left where it lies, and a whole one round-trips whole.
    #[test]
    fn a_worn_input_is_not_spent_and_a_cancel_mends_nothing() {
        let (mut cc, mut gc) = fixture();
        let (dc, nod) = (DeployContent::EMPTY, Deploys::new());
        // The shipped shape: recipe 0 wants one item 0, a stack of one
        // carrying condition (the probe's 400), as the revolver is.
        cc.recipes[0].inputs[0] = (0, 1);
        gc.stack_max[0] = 1;
        let broken = ItemStack {
            item: 0,
            count: 1,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        let mut p = player(&[]);
        p.inv[0] = broken;
        let mut ev = EventQueue::default();
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 10, &mut p, 0, 1, 0, &mut ev);
        let e = ev.entries()[ev.len() - 1];
        assert_eq!((e.code, e.b), (EV_CRAFT_REFUSED, REFUSE_CR_INPUTS));
        assert_eq!(p.inv[0], broken, "nothing spent");
        assert_eq!(p.jobs[0], CraftJob::default());

        // A whole one beside it is spent instead, and a cancel gives back
        // that one, whole; the broken one stays broken.
        p.inv[1] = ItemStack {
            cond: 400,
            ..broken
        };
        let mut ev = EventQueue::default();
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 10, &mut p, 0, 1, 0, &mut ev);
        assert!(ev.is_empty(), "queued: {:?}", ev.entries());
        assert_eq!((p.inv[0], p.inv[1].count), (broken, 0), "the whole one");
        let mut spill = [ItemStack::default(); INV_SLOTS];
        cancel(&cc, &gc, &dc, &nod, 11, &mut p, 0, 0, &mut spill);
        assert_eq!(p.inv[0], broken, "a cancel mended the broken one");
        assert_eq!(
            p.inv[1],
            ItemStack {
                cond: 400,
                ..broken
            }
        );
    }

    #[test]
    fn enqueue_consumes_starts_and_step_pays() {
        let (cc, gc) = fixture();
        let (dc, nod) = (DeployContent::EMPTY, Deploys::new());
        let mut p = player(&[(0, 10)]);
        let mut ev = EventQueue::default();
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 100, &mut p, 0, 2, 0, &mut ev);
        assert!(ev.is_empty(), "no refusal");
        assert_eq!(
            p.jobs[0],
            CraftJob {
                recipe: 0,
                remaining: 2,
                skin: 0
            }
        );
        assert_eq!(inv_count(&p.inv, 0), 4, "3 × 2 consumed up front");
        assert_eq!(p.craft_done_at, 102);

        step_nospill(&cc, &gc, 101, &mut p, &mut ev);
        assert!(ev.is_empty(), "not due yet");
        step_nospill(&cc, &gc, 102, &mut p, &mut ev);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev.entries()[0].code, EV_CRAFT_DONE);
        assert_eq!(ev.entries()[0].b, (2 << 16) | 2, "item 2 × 2 landed");
        assert_eq!(inv_count(&p.inv, 2), 2);
        assert_eq!(p.jobs[0].remaining, 1);
        assert_eq!(p.craft_done_at, 104, "next unit re-arms");

        step_nospill(&cc, &gc, 104, &mut p, &mut ev);
        assert_eq!(p.jobs[0], CraftJob::default(), "batch done, queue empty");
        assert_eq!(p.craft_done_at, 0);
        assert_eq!(inv_count(&p.inv, 2), 4);
    }

    #[test]
    fn refusals_name_their_reason_and_change_nothing() {
        let (cc, gc) = fixture();
        let (dc, nod) = (DeployContent::EMPTY, Deploys::new());
        let mut p = player(&[(0, 100), (1, 100), (2, 100)]);
        let mut ev = EventQueue::default();
        let cases: [(u16, u16, u32); 4] = [
            (99, 1, REFUSE_CR_RECIPE),
            (0, 0, REFUSE_CR_COUNT),
            (0, CRAFT_COUNT_MAX + 1, REFUSE_CR_COUNT),
            // Recipe 2 is gated twice, and the BLUEPRINT is what a
            // player hears — the order `enqueue` states, asserted here so
            // it cannot be swapped back without a red gate.
            (2, 1, REFUSE_CR_BLUEPRINT),
        ];
        for (recipe, count, reason) in cases {
            enqueue(
                &cc, &gc, &SK, 0, &dc, &nod, 10, &mut p, recipe, count, 0, &mut ev,
            );
            let e = ev.entries()[ev.len() - 1];
            assert_eq!((e.code, e.a, e.b), (EV_CRAFT_REFUSED, 7, reason));
        }
        // And with the blueprint learned, the SAME request falls through
        // to the station — so the ordering above is a priority and not a
        // check that swallowed the other one.
        p.known |= 1 << 2;
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 10, &mut p, 2, 1, 0, &mut ev);
        let e = ev.entries()[ev.len() - 1];
        assert_eq!((e.code, e.a, e.b), (EV_CRAFT_REFUSED, 7, REFUSE_CR_STATION));
        // Missing inputs: recipe 1 wants 2×item1 + 1×item2 per unit.
        let mut poor = player(&[(1, 1)]);
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 10, &mut poor, 1, 1, 0, &mut ev);
        let e = ev.entries()[ev.len() - 1];
        assert_eq!(e.b, REFUSE_CR_INPUTS);
        assert_eq!(inv_count(&poor.inv, 1), 1, "nothing consumed on refusal");
        assert_eq!(poor.jobs[0], CraftJob::default());
        // Queue full: fill all four, the fifth bounces.
        let mut busy = player(&[(0, 90)]);
        for _ in 0..CRAFT_QUEUE {
            enqueue(&cc, &gc, &SK, 0, &dc, &nod, 10, &mut busy, 0, 1, 0, &mut ev);
        }
        assert!(busy.jobs.iter().all(|j| j.remaining == 1));
        let before = ev.len();
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 10, &mut busy, 0, 1, 0, &mut ev);
        assert_eq!(ev.entries()[before].b, REFUSE_CR_QUEUE_FULL);
    }

    /// Fast-track (`FastTrackTask`): a queued job jumps to the head and the
    /// jobs ahead of it move back one; a stale index or a wrong recipe is
    /// ignored, and the head cannot be fast-tracked.
    #[test]
    fn fast_track_pulls_a_job_to_the_head() {
        let (cc, gc) = fixture();
        let (dc, nod) = (DeployContent::EMPTY, Deploys::new());
        let mut p = player(&[(0, 30), (1, 20), (2, 20)]);
        let mut ev = EventQueue::default();
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 50, &mut p, 0, 3, 0, &mut ev);
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 50, &mut p, 1, 2, 0, &mut ev);
        let before = p.jobs;
        fast_track(&cc, &dc, &nod, 55, &mut p, 1, 0);
        assert_eq!(p.jobs, before, "a wrong recipe moved the queue");
        fast_track(&cc, &dc, &nod, 55, &mut p, 0, 0);
        assert_eq!(p.jobs, before, "the head was fast-tracked");
        fast_track(&cc, &dc, &nod, 55, &mut p, 1, 1);
        assert_eq!((p.jobs[0], p.jobs[1]), (before[1], before[0]));
        assert!(p.craft_done_at > 55, "the new head did not start");
    }

    #[test]
    fn cancel_refunds_remaining_and_rearms_the_head() {
        let (cc, gc) = fixture();
        let (dc, nod) = (DeployContent::EMPTY, Deploys::new());
        let mut p = player(&[(0, 30), (1, 20), (2, 20)]);
        let mut ev = EventQueue::default();
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 50, &mut p, 0, 3, 0, &mut ev); // 9 × item0
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 50, &mut p, 1, 2, 0, &mut ev); // 4 × item1, 2 × item2
        assert_eq!(inv_count(&p.inv, 0), 21);
        assert_eq!(p.craft_done_at, 52);

        // Cancel the head mid-batch: full refund (nothing completed yet),
        // job 1 becomes the head and re-arms from `tick`.
        cancel(
            &cc,
            &gc,
            &dc,
            &nod,
            55,
            &mut p,
            0,
            0,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(inv_count(&p.inv, 0), 30, "9 refunded");
        assert_eq!(
            p.jobs[0],
            CraftJob {
                recipe: 1,
                remaining: 2,
                skin: 0
            }
        );
        assert_eq!(p.jobs[1], CraftJob::default());
        assert_eq!(p.craft_done_at, 58, "new head restarts its unit");

        // Cancel the now-head after one unit completes: only the
        // remaining unit refunds.
        step_nospill(&cc, &gc, 58, &mut p, &mut ev);
        assert_eq!(p.jobs[0].remaining, 1);
        cancel(
            &cc,
            &gc,
            &dc,
            &nod,
            60,
            &mut p,
            0,
            1,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(inv_count(&p.inv, 1), 18, "2 of 4 came back");
        assert_eq!(inv_count(&p.inv, 2), 19, "1 of 2 came back");
        assert_eq!(p.craft_done_at, 0);

        // Cancelling nothing is silent.
        let before = ev.len();
        cancel(
            &cc,
            &gc,
            &dc,
            &nod,
            61,
            &mut p,
            3,
            0,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        cancel(
            &cc,
            &gc,
            &dc,
            &nod,
            61,
            &mut p,
            99,
            0,
            &mut [ItemStack::default(); INV_SLOTS],
        );
        assert_eq!(ev.len(), before);
    }

    /// The cancel race (`NOW.md` §0cq 7): the click saw A at index 0 and B
    /// behind it, and A finished before the cancel arrived, so the queue
    /// shifted left. A cancel naming (0, A) must not refund B, and one
    /// naming (0, B) cancels B.
    #[test]
    fn a_cancel_racing_a_completion_leaves_the_next_job_alone() {
        let (cc, gc) = fixture();
        let (dc, nod) = (DeployContent::EMPTY, Deploys::new());
        let mut p = player(&[(0, 30), (1, 20), (2, 20)]);
        let mut ev = EventQueue::default();
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 50, &mut p, 0, 1, 0, &mut ev); // A
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 50, &mut p, 1, 2, 0, &mut ev); // B
        assert!(ev.is_empty(), "both queued: {:?}", ev.entries());
        step_nospill(&cc, &gc, 52, &mut p, &mut ev);
        assert_eq!(p.jobs[0].recipe, 1, "A finished and B moved to the head");
        let (jobs, inv) = (p.jobs, p.inv);

        let mut spill = [ItemStack::default(); INV_SLOTS];
        cancel(&cc, &gc, &dc, &nod, 53, &mut p, 0, 0, &mut spill);
        assert_eq!(p.jobs, jobs, "a cancel of A took B off the queue");
        assert_eq!(p.inv, inv, "a cancel of A refunded B");
        assert!(spill.iter().all(|s| s.count == 0));

        cancel(&cc, &gc, &dc, &nod, 53, &mut p, 0, 1, &mut spill);
        assert_eq!(p.jobs[0], CraftJob::default(), "B was cancelled");
        assert_eq!(
            inv_count(&p.inv, 1),
            inv_count(&inv, 1) + 4,
            "B's 4 × item1"
        );
        assert_eq!(
            inv_count(&p.inv, 2),
            inv_count(&inv, 2) + 2,
            "B's 2 × item2"
        );
    }

    #[test]
    fn placed_station_arms_the_gated_recipe() {
        use crate::build::{BuildContent, Pieces, LOC_PLANE};
        use crate::movement::Body;

        let (cc, gc) = fixture();
        let dc = crate::deploy::DeployContent::probe_fixture();
        let mut nod = Deploys::new();
        let mut ev = EventQueue::default();
        // The browser-smoke cell (world::tests guards it walkable), so
        // the any-class workbench can stand on bare terrain.
        const SEED: u64 = 20260731;

        let mut p = player(&[(0, 10), (3, 1)]);
        p.body = Body::at(SEED, &hv(SEED), 2048.0, 2048.0);
        crate::deploy::place_deploy(
            SEED,
            &hv(SEED),
            &dc,
            &BuildContent::probe_fixture(),
            &mut Pieces::new(),
            &mut nod,
            &mut p,
            0,
            1, // fixture row 1: the workbench
            682,
            682,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(
            ev.entries()[ev.len() - 1].code,
            crate::world::EV_DEPLOY_PLACED
        );

        // Beside the bench, the workbench recipe enqueues — once its
        // blueprint is learned, which row 2 also wants (research v0).
        p.known |= 1 << 2;
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 10, &mut p, 2, 1, 0, &mut ev);
        assert_eq!(
            p.jobs[0],
            CraftJob {
                recipe: 2,
                remaining: 1,
                skin: 0
            }
        );

        // Out of the station radius, it refuses again — with the
        // blueprint learned, so the reason is the distance and not the
        // gate that outranks it.
        let mut far = player(&[(0, 10)]);
        far.known |= 1 << 2;
        far.body = Body::at(SEED, &hv(SEED), 2048.0 + STATION_RADIUS_M + 2.0, 2048.0);
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 10, &mut far, 2, 1, 0, &mut ev);
        let e = ev.entries()[ev.len() - 1];
        assert_eq!((e.code, e.b), (EV_CRAFT_REFUSED, REFUSE_CR_STATION));
    }

    /// The ladder's own gate (bench ladder v0), both directions of the ≥:
    /// a tier-2 recipe refuses at a tier-1 bench with the bench in reach —
    /// the defect the old if/else would have shipped, a level-3 recipe
    /// crafting at a level-1 bench — and a HIGHER bench satisfies a lower
    /// recipe, so upgrading a bench never costs a verb.
    #[test]
    fn a_higher_recipe_refuses_at_a_lower_bench_and_not_the_reverse() {
        use crate::build::{BuildContent, Pieces, LOC_PLANE};
        use crate::deploy::{DeployDef, ARCH_WORKBENCH2, PLACE_ANY};
        use crate::movement::Body;

        // The shared fixture, plus: recipe 2 re-gated to the second rung,
        // and a tier-2 bench def appended past the shared set (the
        // `boxed_fixture` precedent — local to this test, so the parity
        // and replay worlds never see it).
        let (mut cc, gc) = fixture();
        cc.recipes[2].station = STATION_WORKBENCH2;
        let mut dc = crate::deploy::DeployContent::probe_fixture();
        let wb2_row = dc.def_count as usize;
        dc.defs[wb2_row] = DeployDef {
            arch: ARCH_WORKBENCH2,
            placement: PLACE_ANY,
            hp: 80,
            matter: crate::deploy::MATTER_METAL,
            item: 3,
            n_costs: 1,
            costs: [(0, 20), (0, 0), (0, 0), (0, 0)],
        };
        dc.def_count += 1;

        const SEED: u64 = 20260731;
        let bc = BuildContent::probe_fixture();
        let mut nod = Deploys::new();
        let mut ev = EventQueue::default();
        let mut p = player(&[(0, 40), (3, 2)]);
        p.known |= 1 << 2;
        p.body = Body::at(SEED, &hv(SEED), 2048.0, 2048.0);

        // A tier-1 bench beside the crafter: the tier-2 recipe still
        // refuses on the station, because near is not rung enough.
        crate::deploy::place_deploy(
            SEED,
            &hv(SEED),
            &dc,
            &bc,
            &mut Pieces::new(),
            &mut nod,
            &mut p,
            0,
            1, // fixture row 1: the tier-1 workbench
            682,
            682,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(
            ev.entries()[ev.len() - 1].code,
            crate::world::EV_DEPLOY_PLACED
        );
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 10, &mut p, 2, 1, 0, &mut ev);
        let e = ev.entries()[ev.len() - 1];
        assert_eq!((e.code, e.b), (EV_CRAFT_REFUSED, REFUSE_CR_STATION));

        // The tier-2 bench on the next cell arms it.
        crate::deploy::place_deploy(
            SEED,
            &hv(SEED),
            &dc,
            &bc,
            &mut Pieces::new(),
            &mut nod,
            &mut p,
            0,
            wb2_row as u16,
            683,
            682,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        assert_eq!(
            ev.entries()[ev.len() - 1].code,
            crate::world::EV_DEPLOY_PLACED
        );
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 10, &mut p, 2, 1, 0, &mut ev);
        assert_eq!(
            p.jobs[0],
            CraftJob {
                recipe: 2,
                remaining: 1,
                skin: 0
            },
            "the matching rung arms the recipe"
        );

        // And the ≥, run the other way: a fresh crafter beside ONLY the
        // tier-2 bench asks for a tier-1 recipe — recipe 2 re-gated back
        // down — and the higher bench satisfies it.
        let mut cc1 = CraftContent::probe_fixture();
        cc1.recipes[2].station = STATION_WORKBENCH1;
        let mut only_wb2 = Deploys::new();
        let mut q = player(&[(0, 40), (3, 2)]);
        q.known |= 1 << 2;
        q.body = Body::at(SEED, &hv(SEED), 2048.0, 2048.0);
        crate::deploy::place_deploy(
            SEED,
            &hv(SEED),
            &dc,
            &bc,
            &mut Pieces::new(),
            &mut only_wb2,
            &mut q,
            0,
            wb2_row as u16,
            682,
            682,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        enqueue(
            &cc1, &gc, &SK, 0, &dc, &only_wb2, 10, &mut q, 2, 1, 0, &mut ev,
        );
        assert_eq!(
            q.jobs[0],
            CraftJob {
                recipe: 2,
                remaining: 1,
                skin: 0
            },
            "a higher bench satisfies a lower recipe"
        );
    }

    /// Was `overflowing_output_is_lost_not_wedged` until 2026-08-14: the
    /// output is no longer lost, it spills. Every assertion that test made
    /// is still made here — the event still reports **zero** reaching the
    /// hands, and the batch still advances — with the one that matters
    /// added, that the units are in the spill rather than nowhere. The
    /// queue not wedging on a full pack is the half that was always the
    /// point, and it is unchanged.
    #[test]
    fn overflowing_output_spills_and_the_queue_still_advances() {
        let (cc, gc) = fixture();
        let (dc, nod) = (DeployContent::EMPTY, Deploys::new());
        // 7 of item 0: the batch consumes 6, so slot 0 keeps one unit and
        // stays occupied — no slot frees up for the output.
        let mut p = player(&[(0, 7)]);
        // Fill every other slot with the output item at stack cap.
        for s in p.inv.iter_mut().skip(1) {
            *s = ItemStack {
                item: 2,
                count: 100,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            };
        }
        let mut ev = EventQueue::default();
        let mut spill = [ItemStack::default(); INV_SLOTS];
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 10, &mut p, 0, 2, 0, &mut ev);
        step(&cc, &gc, &dc, &nod, 12, &mut p, &mut ev, &mut spill);
        let e = ev.entries()[ev.len() - 1];
        assert_eq!(e.code, EV_CRAFT_DONE);
        assert_eq!(
            e.b & 0xFFFF,
            0,
            "nothing reached the hands, and the event says so"
        );
        assert_eq!(
            e.c, cc.recipes[0].out_count as u32,
            "and says how many went to the ground"
        );
        assert_eq!(p.jobs[0].remaining, 1, "the batch still advances");
        assert_eq!(
            inv_count(&spill, 2),
            cc.recipes[0].out_count as u32,
            "the whole output fell to the spill instead of being destroyed"
        );
    }

    /// The craft rebate's arithmetic (craft rebate v0), the reference's
    /// ladder: halved one rung above the recipe's own, quartered two up,
    /// and no further — their wiki prints the Workbench's own time as
    /// 30 / 15 / 7 / 7 s with no bench and at levels 1, 2 and 3. Floored,
    /// never below a tick; a furnace row and an inert zero are untouched.
    #[test]
    fn rebated_ticks_follows_the_ladder_and_stops_at_a_quarter() {
        // A no-station recipe is rung 0 — their Workbench, 900 ticks.
        assert_eq!(rebated_ticks(900, STATION_NONE, 0), 900);
        assert_eq!(rebated_ticks(900, STATION_NONE, 1), 450);
        assert_eq!(rebated_ticks(900, STATION_NONE, 2), 225);
        assert_eq!(
            rebated_ticks(900, STATION_NONE, 3),
            225,
            "capped at a quarter"
        );
        // A workbench-1 recipe starts its ladder one rung up.
        assert_eq!(rebated_ticks(900, STATION_WORKBENCH1, 1), 900);
        assert_eq!(rebated_ticks(900, STATION_WORKBENCH1, 2), 450);
        assert_eq!(rebated_ticks(900, STATION_WORKBENCH1, 3), 225);
        // Below its own rung is not a rebate (the station gate refuses
        // that case before a timer is ever armed).
        assert_eq!(rebated_ticks(900, STATION_WORKBENCH3, 1), 900);
        // Floored, and never to zero: a live row always takes a tick.
        assert_eq!(rebated_ticks(45, STATION_NONE, 1), 22);
        assert_eq!(rebated_ticks(1, STATION_NONE, 3), 1);
        // Smelting is not the bench ladder.
        assert_eq!(rebated_ticks(60, STATION_FURNACE, 3), 60);
        // An inert row stays inert.
        assert_eq!(rebated_ticks(0, STATION_NONE, 3), 0);
    }

    /// One crafter per bench, each reading exactly one rung: a no-station
    /// recipe crafts in full, half, a quarter, and still a quarter as the
    /// bench beside it climbs — measured on the timer `enqueue` arms, with
    /// real placed benches and the sim's own reach.
    #[test]
    fn a_higher_bench_halves_then_quarters_the_unit() {
        use crate::build::{BuildContent, Pieces, LOC_PLANE};
        use crate::deploy::{DeployDef, ARCH_WORKBENCH2, ARCH_WORKBENCH3, PLACE_ANY};
        use crate::movement::Body;
        const SEED: u64 = 20260731;

        let (mut cc, gc) = fixture();
        cc.recipes[1].ticks = 40;
        let mut dc = crate::deploy::DeployContent::probe_fixture();
        let wb2 = dc.def_count;
        let wb3 = wb2 + 1;
        for (row, arch) in [(wb2, ARCH_WORKBENCH2), (wb3, ARCH_WORKBENCH3)] {
            dc.defs[row as usize] = DeployDef {
                arch,
                placement: PLACE_ANY,
                hp: 80,
                matter: crate::deploy::MATTER_METAL,
                item: 3,
                n_costs: 1,
                costs: [(0, 20), (0, 0), (0, 0), (0, 0)],
            };
        }
        dc.def_count += 2;
        let bc = BuildContent::probe_fixture();
        let mut ev = EventQueue::default();
        let mut armed = |row: Option<u16>| -> u64 {
            let mut nod = Deploys::new();
            let mut p = player(&[(1, 4), (2, 2), (3, 1)]);
            p.body = Body::at(SEED, &hv(SEED), 2048.0, 2048.0);
            if let Some(row) = row {
                crate::deploy::place_deploy(
                    SEED,
                    &hv(SEED),
                    &dc,
                    &bc,
                    &mut Pieces::new(),
                    &mut nod,
                    &mut p,
                    0,
                    row,
                    682,
                    682,
                    0,
                    LOC_PLANE,
                    crate::footprint::Pose::CENTRE,
                    &mut ev,
                );
                assert_eq!(
                    ev.entries()[ev.len() - 1].code,
                    crate::world::EV_DEPLOY_PLACED
                );
            }
            enqueue(&cc, &gc, &SK, 0, &dc, &nod, 100, &mut p, 1, 1, 0, &mut ev);
            assert_eq!(p.jobs[0].remaining, 1, "the craft queued");
            p.craft_done_at - 100
        };
        assert_eq!(armed(None), 40, "no bench: the recipe's own time");
        assert_eq!(
            armed(Some(1)),
            20,
            "a level-1 bench halves a no-station recipe"
        );
        assert_eq!(armed(Some(wb2)), 10, "a level-2 bench quarters it");
        assert_eq!(
            armed(Some(wb3)),
            10,
            "and a level-3 bench stops at the quarter"
        );
    }

    /// The rebate is read when a unit STARTS — the reference's per-task end
    /// time. Walk away with a unit in hand and that unit keeps the rate it
    /// began at; the next one arms at full time. Walk back and the unit
    /// already running is not re-rated either.
    #[test]
    fn the_rebate_is_read_at_each_unit_start() {
        use crate::build::{BuildContent, Pieces, LOC_PLANE};
        use crate::movement::Body;
        const SEED: u64 = 20260731;

        let (mut cc, gc) = fixture();
        cc.recipes[1].ticks = 40;
        let dc = crate::deploy::DeployContent::probe_fixture();
        let mut nod = Deploys::new();
        let mut ev = EventQueue::default();
        let mut spill = [ItemStack::default(); INV_SLOTS];
        let mut p = player(&[(1, 8), (2, 4), (3, 1)]);
        let at_bench = Body::at(SEED, &hv(SEED), 2048.0, 2048.0);
        p.body = at_bench;
        crate::deploy::place_deploy(
            SEED,
            &hv(SEED),
            &dc,
            &BuildContent::probe_fixture(),
            &mut Pieces::new(),
            &mut nod,
            &mut p,
            0,
            1, // fixture row 1: the level-1 workbench
            682,
            682,
            0,
            LOC_PLANE,
            crate::footprint::Pose::CENTRE,
            &mut ev,
        );
        enqueue(&cc, &gc, &SK, 0, &dc, &nod, 100, &mut p, 1, 3, 0, &mut ev);
        assert_eq!(
            p.craft_done_at, 120,
            "the first unit starts at the bench: half"
        );

        // Walk out of the station radius mid-unit: the unit in hand keeps
        // its rate, and the next one starts at full time.
        p.body = Body::at(SEED, &hv(SEED), 2048.0 + STATION_RADIUS_M + 3.0, 2048.0);
        step(&cc, &gc, &dc, &nod, 120, &mut p, &mut ev, &mut spill);
        assert_eq!(p.jobs[0].remaining, 2, "the first unit landed");
        assert_eq!(
            p.craft_done_at, 160,
            "the next unit starts away from it: full"
        );

        // Walk back: the running unit is not re-rated, the one after it is.
        p.body = at_bench;
        step(&cc, &gc, &dc, &nod, 159, &mut p, &mut ev, &mut spill);
        assert_eq!(
            p.craft_done_at, 160,
            "a running unit keeps the rate it began at"
        );
        step(&cc, &gc, &dc, &nod, 160, &mut p, &mut ev, &mut spill);
        assert_eq!(
            p.craft_done_at, 180,
            "back at the bench, the next unit halves"
        );
    }
}
