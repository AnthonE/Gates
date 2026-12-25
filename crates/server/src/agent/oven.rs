//! Ovens: the fire, the recycler and the research table, worked the way a
//! player works them. The sim makes them one class (`sim_core::oven`): a
//! container a press switches on, that turns what is put in it into
//! something else while it runs. So the session at one is one routine
//! ([`Session`]): open it with `E`, move stacks in and out with its panel
//! open, switch it on with the same key the human client's `C` sends, watch
//! it, switch it off, shut the panel. What goes in and what comes out is
//! the [`Work`]:
//!
//! - **Cook**: raw meat off a kill is no food until a fire has had it
//!   (`content/cooking.toml`). Wood goes in the fuel slot and the meat on the
//!   grill (Rust's camp fire, `sim_core::oven::FIRE_LAYOUT`); what comes off
//!   is taken; the fire is put out when the last piece is done.
//! - **Warm**: the same fire with only wood in it, kept lit while the body
//!   beside it is cold or still mending ([`wants_warmth`]): a lit fire takes
//!   the chill away and its comfort mends a body to 80 % fast
//!   (`sim_core::exposure`). Put out once it is warm and whole.
//! - **Recycle**: salvaged parts go into a recycler, and junk,
//!   fragments and cloth come out; it is switched off when the last is
//!   taken apart.
//! - **Research**: a looted sample and the junk it costs go into a research
//!   table; the paper it makes comes out, to be read (`agent::build`'s
//!   blueprint op does the reading, and puts the table up).
//!
//! [`DeviceJob`] is a cook or a recycle as a goal: to its own fire or
//! recycler near here, or one it has seen, or one it puts down (a fire pit
//! crafted first), and a [`Session`] there. Everything it knows of a device
//! is what its panel shows and the lit set the server announces; what turns
//! into what is the wiki's (`agent::wiki::Page::{cooks, recycles}`).

use crate::agent::build::{aim_point, craft_fits, e_picks_by, item_named, recipe_for, Stations};
use crate::agent::hands::Hands;
use crate::agent::home::{belt_move, HOLD_TICKS, SPOT_TRIES};
use crate::agent::intent::{yaw_toward, Intent, Look};
use crate::agent::route::{Route, Step};
use crate::agent::site::foundation_goes;
use crate::agent::wiki::{Book, Class};
use crate::mind::Why;
use client_core::core::ClientCore;
use protocol::EntityState;
use sim_core::bots::OpAddr;
use sim_core::build::{build_cell_of, LOC_PLANE};
use sim_core::deploy::{box_key, cell_center, ARCH_FIRE, ARCH_HEARTH, REFUSE_D_COST};
use sim_core::gather::{ItemStack, NO_ITEM};
use sim_core::inventory::CONT_BOX;
use sim_core::limits::{HOTBAR_SLOTS, INV_SLOTS, MAX_BUILD_COORD, TICK_HZ};
use sim_core::movement::POS_XZ_Q;
use sim_core::oven::{fuel_slots, input_slots, output_slots};
use sim_core::research::{TABLE_COIN_SLOT, TABLE_ITEM_SLOT};
use sim_core::terrain::Haven;

/// The deployables the work is done at, by catalog name.
pub const FIRE_ITEM: &str = "Camp Fire";
pub const RECYCLER_ITEM: &str = "Recycler";
pub const TABLE_ITEM: &str = "Research Table";
/// Pieces of meat laid on the grill at once. A camp fire's grill is one slot
/// (`sim_core::oven::FIRE_LAYOUT`, Rust's), so they cook one after another.
pub const COOK_LOAD: u16 = 8;
/// Fuel laid in at a time, and the least it is topped up from: a unit burns
/// a few seconds, a piece of meat cooks in fifteen.
pub const FUEL_LOAD: u16 = 20;
const FUEL_LOW: u32 = 4;
/// Fuel a cook wants in the pack before it is worth going.
pub const FUEL_MIN: u32 = 10;
/// A warm-up is over below this much cold, per cent of the meter (the HUD
/// shows COLD from 25).
pub const WARM_ENOUGH_PCT: u8 = 10;
/// …and once a fire's comfort has mended the body to this share of its hp:
/// comfort's cap is 80 % (`content/balance.toml` `regen_*`), so a little
/// under it.
pub const REST_HP_PCT: u32 = 75;
/// A body this hungry or thirsty, per cent, does not mend by a fire: it
/// eats and drinks first.
const REST_FED_PCT: u32 = 25;
/// Its own device this near is walked to rather than another put down; a
/// recycler it has seen, this near, is walked to.
pub const KEEP_M: f32 = 80.0;
/// A fire to warm by is walked this far to: half a minute's run. At a
/// cook's eighty metres a crew had seventy-six of them standing by its
/// first evening.
pub const WARM_M: f32 = 160.0;
pub const SEEN_NEAR_M: f32 = 200.0;
/// It works a device from this far off its middle.
pub const STAND_M: f32 = 1.8;
const STAND_SLACK_M: f32 = 0.6;
/// A device goes down this far from the feet, in front.
const PUT_NEAR_M: f32 = 1.5;
const PUT_FAR_M: f32 = 3.5;
/// With nowhere in reach to put it (its own yard all round), it walks to
/// the nearest open cell this many cells off.
const OPEN_CELLS: i32 = 6;
/// An answer to a deploy, an open, a move or a switch comes within this long.
const VERDICT_TICKS: u32 = 3 * TICK_HZ;
/// After a move is answered, the panel catches up this soon.
const SETTLE_TICKS: u32 = 3;
/// Moves one session makes at most.
pub const MAX_MOVES: u8 = 64;
/// Presses that went unanswered or that `E` would not take, before the
/// session gives up.
const MAX_TRIES: u8 = 3;
/// A cook or a recycle that came to nothing is not offered again for this
/// long.
pub const RETRY_TICKS: u32 = 60 * TICK_HZ;
/// The walk out of the Verdigris looks along its line in steps this long,
/// and goes this far past the first clear one.
const OUT_STEP_M: f32 = 8.0;
const OUT_PAST_M: f32 = 16.0;
/// A warm-up that came to nothing (no ground for a fire, no way to it) is
/// not offered again for this long: the cold is still there a minute on,
/// and so is the ground.
pub const WARM_RETRY_TICKS: u32 = 5 * 60 * TICK_HZ;
/// The drift left at a press, once the eyes have settled.
const PRESS_SLACK_M: f32 = 0.1;

/// Rows of [`Keep`].
pub const KEEP_ROWS: usize = 4;

/// Salvage a recycle leaves whole, and how many units of each: what the
/// gear its base still has to make takes (`Builder::kept_whole`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Keep {
    rows: [(u16, u32); KEEP_ROWS],
    n: u8,
}

impl Keep {
    pub const NONE: Keep = Keep {
        rows: [(0, 0); KEEP_ROWS],
        n: 0,
    };

    pub fn add(&mut self, item: u16, units: u32) {
        let n = usize::from(self.n);
        if let Some(r) = self.rows[..n].iter_mut().find(|r| r.0 == item) {
            r.1 = r.1.saturating_add(units);
        } else if n < KEEP_ROWS {
            self.rows[n] = (item, units);
            self.n += 1;
        }
    }

    /// Keep at least `units` of `item`.
    pub fn at_least(&mut self, item: u16, units: u32) {
        let more = units.saturating_sub(self.units(item));
        if more > 0 {
            self.add(item, more);
        }
    }

    /// Units of `item` kept whole.
    pub fn units(&self, item: u16) -> u32 {
        self.rows[..usize::from(self.n)]
            .iter()
            .find(|r| r.0 == item)
            .map_or(0, |r| r.1)
    }
}

/// What a session at a device is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    Cook,
    /// A fire kept lit to stand by ([`wants_warmth`]).
    Warm,
    Recycle,
    /// Paper for this sample, paid with `cost` of the research coin.
    Research {
        sample: u16,
        cost: u16,
    },
    /// Keep the crew's vending machine (`agent::shop`): its takings out,
    /// the wares in, its offers set.
    Shop,
}

impl Work {
    /// The device it is done at.
    pub fn device(self) -> &'static str {
        match self {
            Work::Cook | Work::Warm => FIRE_ITEM,
            Work::Recycle => RECYCLER_ITEM,
            Work::Research { .. } => TABLE_ITEM,
            Work::Shop => crate::agent::shop::SHOP_ITEM,
        }
    }

    /// The device stops on its own (a research lands); the others run until
    /// they are switched off.
    fn stops_itself(self) -> bool {
        matches!(self, Work::Research { .. })
    }
}

/// What a device job or session wants next. `explorer.rs` (or the builder)
/// sends the verbs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tend {
    Go(Intent),
    /// Craft the device (`encode_action_craft`).
    Craft {
        recipe: u16,
    },
    /// Move a stack to the belt (`encode_action_move`).
    Belt {
        from: u8,
        to: u8,
        count: u16,
    },
    /// Put the device down, it in hand (`encode_action_deploy`).
    Deploy {
        row: u16,
        cx: u16,
        cz: u16,
        intent: Intent,
    },
    /// Open the device (`encode_action_container`).
    Open {
        key: u32,
        intent: Intent,
    },
    /// Move a stack with the device's panel open (`encode_action_move`):
    /// into it from the pack, or out of it into the pack.
    Move {
        key: u32,
        into: bool,
        from: u8,
        to: u8,
        count: u16,
        intent: Intent,
    },
    /// Switch it on or off (`encode_action_use`).
    Switch {
        at: OpAddr,
        intent: Intent,
    },
    /// Set or clear one of a vending machine's offers
    /// (`encode_action_shop`).
    Offer {
        key: u32,
        act: protocol::ShopAct,
        intent: Intent,
    },
    /// Shut the panel: the session is over once this is sent.
    Close(Intent),
    Done,
    Fail(Why),
}

/// What working devices has come to.
#[derive(Clone, Copy, Debug, Default)]
pub struct OvenStats {
    pub sessions: u64,
    /// Devices put down.
    pub placed: u64,
    pub laid: u64,
    pub cooked: u64,
    pub burnt: u64,
    /// Stacks put into a recycler.
    pub recycled: u64,
    /// Paper taken out of a research table.
    pub papers: u64,
}

/// Units of an item in the pack and belt.
fn carried(core: &ClientCore, item: u16) -> u32 {
    core.inv[..INV_SLOTS]
        .iter()
        .filter(|s| s.count > 0 && s.item == item)
        .map(|s| u32::from(s.count))
        .sum()
}

fn units(slots: &[ItemStack], item: u16) -> u32 {
    slots
        .iter()
        .filter(|s| s.count > 0 && s.item == item)
        .map(|s| u32::from(s.count))
        .sum()
}

/// Something the fire is wanted for: it cooks into food and is not food
/// yet (raw meat; not cooked meat, which only burns).
pub fn raw(book: &Book, item: u16) -> bool {
    let page = book.page(item);
    page.cooks != NO_ITEM && page.class != Class::Food && book.page(page.cooks).class == Class::Food
}

/// The body wants a fire's warmth: it is cold, or hurt and fed and watered
/// enough for a fire's comfort to mend it.
pub fn wants_warmth(core: &ClientCore) -> bool {
    let pct = |v: u16, max: u16| u32::from(v) * 100 / u32::from(max.max(1));
    let fed = pct(core.food, core.max_food) >= REST_FED_PCT
        && pct(core.water, core.max_water) >= REST_FED_PCT;
    core.cold_hurting
        || core.cold_pct >= WARM_ENOUGH_PCT
        || (fed && core.hp_max > 0 && pct(core.hp, core.hp_max) < REST_HP_PCT)
}

/// The Verdigris stands on the ground here: a body by a fire on it does
/// not mend (its meter rises, and past `fel_regen_max` regen stops). Read
/// as the meter reads it (`sim_core::blight`): the heart, its creep and the
/// hot spots, now. The wipe's outbreaks are drawn from a salt the agent is
/// not sent, so those are not seen.
pub fn verdigris(core: &ClientCore, haven: &Haven, x: f32, z: f32) -> bool {
    use sim_core::blight;
    let tick = core.server_tick_est().max(0.0) as u64;
    let now = blight::now(&blight::Plan::default(), haven, tick, core.arc.fel_tier());
    if !blight::within_reach(&now, x, z) {
        return false;
    }
    let seed = core.predict.seed();
    let ground = sim_core::terrain::ground(seed, haven, x, z);
    blight::depth(&now, seed, x, z, ground).any() > 0.0
}

/// Where a body in the Verdigris walks to be out of it: the first clear
/// ground on the line to the town's ward (which holds it back), a little
/// past the edge; the ward itself if the line never clears.
pub fn out_of_verdigris(core: &ClientCore, haven: &Haven, x: f32, z: f32) -> [f32; 2] {
    let (wx, wz) = sim_core::blight::ward_centre(haven);
    let d = (wx - x).hypot(wz - z);
    let at = |m: f32| {
        let t = m.min(d) / d.max(f32::EPSILON);
        [x + (wx - x) * t, z + (wz - z) * t]
    };
    let mut m = OUT_STEP_M;
    while m < d {
        let [px, pz] = at(m);
        if !verdigris(core, haven, px, pz) {
            return at(m + OUT_PAST_M);
        }
        m += OUT_STEP_M;
    }
    [wx, wz]
}

/// What a session puts into the device for its work, from the pack.
fn feeds(work: Work, core: &ClientCore, book: &Book, item: u16) -> bool {
    match work {
        Work::Cook => raw(book, item),
        Work::Warm => item == book.fuel(),
        Work::Recycle => book.page(item).recycles,
        Work::Research { sample, .. } => item == sample,
        Work::Shop => crate::agent::shop::ware(core, item),
    }
}

/// Units of what a work feeds a device that the pack holds, past what
/// `keep` keeps whole.
pub fn held_for(work: Work, core: &ClientCore, book: &Book, keep: &Keep) -> u32 {
    let held: u32 = core.inv[..INV_SLOTS]
        .iter()
        .filter(|s| s.count > 0 && feeds(work, core, book, s.item))
        .map(|s| u32::from(s.count))
        .sum();
    let kept: u32 = keep.rows[..usize::from(keep.n)]
        .iter()
        .filter(|&&(item, _)| feeds(work, core, book, item))
        .map(|&(item, units)| units.min(carried(core, item)))
        .sum();
    held.saturating_sub(kept)
}

/// The deployable row a device is, and its item.
pub fn device_row(core: &ClientCore, name: &str) -> Option<(u16, u16)> {
    let item = item_named(core, name)?;
    let defs = &core.deploy_defs;
    (0..core.deploy_defs_have.min(defs.def_count))
        .find(|&row| {
            let def = defs.defs[usize::from(row)];
            def.hp > 0 && def.item == item
        })
        .map(|row| (row, item))
}

/// The device a work is done at stands at this ground cell, per the mirror.
pub fn stands(core: &ClientCore, work: Work, (cx, cz): (u16, u16)) -> bool {
    let Some((row, _)) = device_row(core, work.device()) else {
        return false;
    };
    core.deploys
        .entries()
        .iter()
        .any(|d| (d.cx, d.cz, d.level, d.loc) == (cx, cz, 0, LOC_PLANE) && u16::from(d.row) == row)
}

/// Every ground cell the work's device stands on, per the mirror: whoever
/// put it down.
pub fn standing(core: &ClientCore, work: Work) -> impl Iterator<Item = (u16, u16)> + '_ {
    let row = device_row(core, work.device()).map(|(row, _)| row);
    core.deploys
        .entries()
        .iter()
        .filter(move |d| {
            d.level == 0 && d.loc == LOC_PLANE && row.is_some_and(|r| u16::from(d.row) == r)
        })
        .map(|d| (d.cx, d.cz))
}

/// A ground cell no base claims: no hearth standing within a claim's reach.
/// A fire there is anybody's (it takes no lock), so a body borrows it rather
/// than putting another down: fires left wherever bodies wandered filled the
/// island's container store, and nobody could place a furnace.
pub fn open_ground(core: &ClientCore, (cx, cz): (u16, u16)) -> bool {
    let (x, z) = cell_center(cx, cz);
    let r = crate::agent::site::CLAIM_KEEP_M;
    let defs = &core.deploy_defs;
    !core.deploys.entries().iter().any(|d| {
        defs.defs
            .get(usize::from(d.row))
            .is_some_and(|def| def.arch == ARCH_HEARTH)
            && {
                let (hx, hz) = cell_center(d.cx, d.cz);
                (hx - x) * (hx - x) + (hz - z) * (hz - z) <= r * r
            }
    })
}

/// The nearest of these cells holding the work's device within `within`
/// metres of (`x`, `z`).
pub fn nearest(
    core: &ClientCore,
    work: Work,
    cells: impl Iterator<Item = (u16, u16)>,
    x: f32,
    z: f32,
    within: f32,
) -> Option<(u16, u16)> {
    let mut best: Option<(f32, (u16, u16))> = None;
    for cell in cells {
        let (mx, mz) = cell_center(cell.0, cell.1);
        let d = (mx - x).hypot(mz - z);
        if d <= within && best.is_none_or(|(b, _)| d < b) && stands(core, work, cell) {
            best = Some((d, cell));
        }
    }
    best.map(|(_, cell)| cell)
}

/// THE GATE's research table, its ground cell, while the town stands: the
/// public one anybody may use (`sim_core::town::STATIONS`).
pub fn town_table(core: &ClientCore) -> Option<(u16, u16)> {
    let town = core.haven().town;
    if !town.live {
        return None;
    }
    let cell = |m: f32| (m / sim_core::build::BUILD_CELL_M) as u16;
    (0..sim_core::town::STATIONS.len())
        .filter_map(|k| sim_core::town::station_world(&town, k))
        .find(|&(arch, ..)| arch == "research")
        .map(|(_, x, z)| (cell(x), cell(z)))
}

/// The research row of `item` while this body does not know its recipe.
fn unknown_row(core: &ClientCore, item: u16) -> Option<sim_core::research::ResearchRow> {
    let rc = &core.research;
    if core.research_have < rc.row_count || item == rc.blueprint {
        return None;
    }
    rc.row_for(item)
        .copied()
        .filter(|r| !sim_core::research::knows(core.known(), r.recipe))
}

/// The bench's tree would teach this row now: its parent learned and a
/// bench of its rung this body's (`tier`, its best).
fn tree_teaches(core: &ClientCore, tier: u8, row: &sim_core::research::ResearchRow) -> bool {
    use sim_core::research::{knows, node_tier, NO_RECIPE};
    let Some(def) = core.recipes.recipes.get(usize::from(row.recipe)) else {
        return false;
    };
    (row.requires == NO_RECIPE || knows(core.known(), row.requires))
        && tier >= node_tier(def.station)
}

/// The junk a research of `item` costs, while it is a found thing this
/// body would take to a research table: one it has no blueprint for that
/// the tree would not teach it now. The table eats the sample and the tree
/// does not, for the same junk, so what the tree teaches is kept for use
/// and researched only from a spare ([`research`]).
pub fn for_paper(core: &ClientCore, tier: u8, item: u16) -> Option<u16> {
    unknown_row(core, item)
        .filter(|r| !tree_teaches(core, tier, r))
        .map(|r| r.cost)
}

/// The research to go and do: the cheapest sample in the pack it would
/// make paper of, with the junk for it carried too.
pub fn research(core: &ClientCore, tier: u8) -> Option<Work> {
    let junk = carried(core, core.research.coin);
    core.inv[..INV_SLOTS]
        .iter()
        .filter(|s| s.count > 0)
        .filter_map(|s| {
            let row = unknown_row(core, s.item)?;
            let spare = carried(core, s.item) >= 2;
            (u32::from(row.cost) <= junk && (spare || !tree_teaches(core, tier, &row)))
                .then_some((s.item, row.cost))
        })
        .min_by_key(|&(_, cost)| cost)
        .map(|(sample, cost)| Work::Research { sample, cost })
}

/// A research of `sample` while its recipe is still unknown: the job that
/// goes back for paper (or a sample) it left in a table.
pub fn research_of(core: &ClientCore, sample: u16) -> Option<Work> {
    unknown_row(core, sample).map(|r| Work::Research {
        sample,
        cost: r.cost,
    })
}

/// A pack slot holding paper that teaches `item`.
pub fn paper_of(core: &ClientCore, item: u16) -> Option<u8> {
    (0..INV_SLOTS)
        .find(|&i| sim_core::research::blueprint_target(&core.research, core.inv[i]) == Some(item))
        .map(|i| i as u8)
}

/// A pack slot holding paper for a recipe this body does not know yet.
pub fn unread(core: &ClientCore) -> Option<u8> {
    let rc = &core.research;
    (0..INV_SLOTS)
        .find(|&i| {
            sim_core::research::blueprint_target(rc, core.inv[i])
                .and_then(|t| unknown_row(core, t))
                .is_some()
        })
        .map(|i| i as u8)
}

/// A research table holds somebody else's work: running, or loaded with a
/// sample or junk that is not this work's. Found so before this session put
/// anything in, it is left to them. Paper left in an idle, unpaid table is
/// anybody's, as at Rust's outpost, and comes off first: the player who ran
/// it had the panel open when it landed, and a sheet left there would shut
/// the table to everyone else for good.
fn in_use(core: &ClientCore, work: Work, slots: &[ItemStack], lit: bool) -> bool {
    let Work::Research { sample, .. } = work else {
        return false;
    };
    let (item, coin) = (slots[TABLE_ITEM_SLOT], slots[TABLE_COIN_SLOT]);
    let paper = sim_core::research::blueprint_target(&core.research, item);
    let ours = item.item == sample || paper == Some(sample);
    let left = paper.is_some() && coin.count == 0;
    lit || (item.count > 0 && !ours && !left) || (item.count == 0 && coin.count > 0)
}

/// Can a cook or a recycle go now: what the work takes, in the pack (and
/// fuel for a fire), and a device to do it at: one in `near` (its own or
/// one seen, already found standing near), one in the pack, or (a fire
/// pit) the wood to make one.
pub fn can_tend(core: &ClientCore, book: &Book, work: Work, near: bool, keep: &Keep) -> bool {
    if !book.ready() || held_for(work, core, book, keep) == 0 {
        return false;
    }
    let fuel = book.fuel();
    if matches!(work, Work::Cook | Work::Warm)
        && (fuel == NO_ITEM || carried(core, fuel) < FUEL_MIN)
    {
        return false;
    }
    if near {
        return true;
    }
    let Some((_, item)) = device_row(core, work.device()) else {
        return false;
    };
    if carried(core, item) > 0 {
        return true;
    }
    // A fire pit is made from the fuel itself, anywhere: enough for the pit
    // and a fire's worth.
    matches!(work, Work::Cook | Work::Warm)
        && recipe_for(core, item, &Stations::NONE).is_some_and(|(r, ..)| {
            let def = core.recipes.recipes[usize::from(r)];
            def.inputs[..usize::from(def.n_inputs).min(def.inputs.len())]
                .iter()
                .all(|&(input, need)| {
                    let extra = if input == fuel { FUEL_MIN } else { 0 };
                    carried(core, input) >= u32::from(need) + extra
                })
        })
}

/// A cell a device goes down on, in front of the body: bare ground the
/// foundation's terrain rule takes, nothing built or put down on it, clear
/// of `avoid` (its own base), and not one refused already.
fn put_cell(
    core: &ClientCore,
    seed: u64,
    haven: &Haven,
    body: &EntityState,
    refused: &[(u16, u16)],
    avoid: impl Fn(u16, u16) -> bool,
) -> Option<(u16, u16)> {
    let (x, z) = (body.qx as f32 * POS_XZ_Q, body.qz as f32 * POS_XZ_Q);
    let (fx, fz) = sim_core::yaw_dir(body.yaw);
    let aim = (x + fx * 2.5, z + fz * 2.5);
    open_cell(
        core,
        seed,
        haven,
        body,
        refused,
        avoid,
        2,
        (PUT_NEAR_M, PUT_FAR_M),
        aim,
    )
}

/// The cell `put_cell` would take within `reach` cells of the body and
/// `(near, far)` metres of its feet, the one nearest `aim`.
#[allow(clippy::too_many_arguments)]
fn open_cell(
    core: &ClientCore,
    seed: u64,
    haven: &Haven,
    body: &EntityState,
    refused: &[(u16, u16)],
    avoid: impl Fn(u16, u16) -> bool,
    reach: i32,
    (near, far): (f32, f32),
    (ax, az): (f32, f32),
) -> Option<(u16, u16)> {
    let (x, z) = (body.qx as f32 * POS_XZ_Q, body.qz as f32 * POS_XZ_Q);
    let (bx, bz) = (build_cell_of(x), build_cell_of(z));
    let mut best: Option<(f32, u16, u16)> = None;
    for dz in -reach..=reach {
        for dx in -reach..=reach {
            let (cx, cz) = (bx + dx, bz + dz);
            if !(0..MAX_BUILD_COORD as i32).contains(&cx)
                || !(0..MAX_BUILD_COORD as i32).contains(&cz)
            {
                continue;
            }
            let (cx, cz) = (cx as u16, cz as u16);
            let (mx, mz) = cell_center(cx, cz);
            let d = (mx - x).hypot(mz - z);
            let score = (mx - ax).hypot(mz - az);
            if !(near..=far).contains(&d)
                || refused.contains(&(cx, cz))
                || best.is_some_and(|(b, ..)| score >= b)
                || avoid(cx, cz)
                || core.pieces.cols().get(cx, cz).planes & 1 != 0
                || core
                    .deploys
                    .entries()
                    .iter()
                    .any(|r| r.cx == cx && r.cz == cz && r.level == 0)
                || !foundation_goes(seed, haven, cx, cz)
            {
                continue;
            }
            best = Some((score, cx, cz));
        }
    }
    best.map(|(_, cx, cz)| (cx, cz))
}

/// Where `count` of `item` lands among `slots` (tried in `order`): onto a
/// stack of the same item with room, else an empty slot.
fn land(
    slots: &[ItemStack],
    order: impl Iterator<Item = usize> + Clone,
    item: u16,
    count: u16,
    cap: u16,
) -> Option<(u8, u16)> {
    if cap == 0 || count == 0 {
        return None;
    }
    let count = count.min(cap);
    let merge = order.clone().find_map(|i| {
        let d = slots[i];
        let room = cap.saturating_sub(d.count);
        (d.count > 0 && d.item == item && room > 0).then(|| (i as u8, count.min(room)))
    });
    merge.or_else(|| {
        order
            .clone()
            .find(|&i| slots[i].count == 0)
            .map(|i| (i as u8, count))
    })
}

/// One move at an open device: `(into the device, from slot, to slot,
/// count)`.
pub type Shift = (bool, u8, u8, u16);

/// The next move at an open device for its work, or `None` when there is
/// nothing to move. Whatever the device made comes off first.
///
/// - Cook: off whatever is done (cooked food, burnt food, charcoal) and
///   anything out of its band; then fuel into the fuel slot when it runs
///   low; then raw food onto the grill, up to [`COOK_LOAD`] pieces.
/// - Recycle: off whatever it took apart; then each stack of what it
///   takes apart onto a free slot, short of what `keep` keeps whole.
/// - Research: off the paper; nothing while it runs (the table is locked);
///   the sample, one unit, into the item slot and the coin it costs into
///   the coin slot while there is no paper for it yet; the coin left over
///   back out once there is.
pub fn plan(
    work: Work,
    core: &ClientCore,
    book: &Book,
    slots: &[ItemStack],
    lit: bool,
    keep: &Keep,
) -> Option<Shift> {
    let cap = |item: u16| core.catalog.row(usize::from(item)).stack_max;
    let pack = &core.inv[..INV_SLOTS];
    let into_pack = (HOTBAR_SLOTS..INV_SLOTS).chain(0..HOTBAR_SLOTS);
    let take = |i: usize, s: &ItemStack| {
        land(pack, into_pack.clone(), s.item, s.count, cap(s.item))
            .map(|(to, count)| (false, i as u8, to, count))
    };
    let from_pack = |want: &dyn Fn(u16) -> bool| {
        (0..INV_SLOTS).find(|&i| pack[i].count > 0 && want(pack[i].item))
    };
    match work {
        Work::Cook => {
            let fuel = book.fuel();
            let (fire, grill) = (fuel_slots(ARCH_FIRE), input_slots(ARCH_FIRE));
            for (i, s) in slots.iter().enumerate() {
                let home = if s.item == fuel {
                    fire.contains(&i)
                } else {
                    raw(book, s.item) && grill.contains(&i)
                };
                if s.count > 0 && !home {
                    if let Some(shift) = take(i, s) {
                        return Some(shift);
                    }
                }
            }
            let laid = units(&slots[fire.clone()], fuel);
            if laid < FUEL_LOW {
                if let Some(from) = from_pack(&|item| item == fuel) {
                    let want = FUEL_LOAD.saturating_sub(laid as u16).min(pack[from].count);
                    if let Some((to, count)) = land(slots, fire, fuel, want, cap(fuel)) {
                        return Some((true, from as u8, to, count));
                    }
                }
            }
            let cooking: u32 = slots[grill.clone()]
                .iter()
                .filter(|s| s.count > 0 && raw(book, s.item))
                .map(|s| u32::from(s.count))
                .sum();
            if cooking >= u32::from(COOK_LOAD) {
                return None;
            }
            let from = from_pack(&|item| raw(book, item))?;
            let item = pack[from].item;
            let want = (COOK_LOAD - cooking as u16).min(pack[from].count);
            let (to, count) = land(slots, grill, item, want, cap(item))?;
            Some((true, from as u8, to, count))
        }
        Work::Warm => {
            // Only wood: whatever else is in the fire or on the grill (what
            // a cook left) comes off, and fuel goes in when it runs low.
            // The output is left be: the charcoal the burning makes lands
            // there and never stops the fire, and taking it would spend
            // the session's moves while the body waits to warm.
            let (fuel, fire) = (book.fuel(), fuel_slots(ARCH_FIRE));
            let out = output_slots(ARCH_FIRE);
            for (i, s) in slots.iter().enumerate() {
                if s.count > 0 && !out.contains(&i) && !(s.item == fuel && fire.contains(&i)) {
                    if let Some(shift) = take(i, s) {
                        return Some(shift);
                    }
                }
            }
            if units(&slots[fire.clone()], fuel) >= FUEL_LOW {
                return None;
            }
            let from = from_pack(&|item| item == fuel)?;
            let laid = units(&slots[fire.clone()], fuel);
            let want = FUEL_LOAD.saturating_sub(laid as u16).min(pack[from].count);
            let (to, count) = land(slots, fire, fuel, want, cap(fuel))?;
            Some((true, from as u8, to, count))
        }
        Work::Recycle => {
            for (i, s) in slots.iter().enumerate() {
                if s.count > 0 && !book.page(s.item).recycles {
                    if let Some(shift) = take(i, s) {
                        return Some(shift);
                    }
                }
            }
            let spare = |item: u16| carried(core, item).saturating_sub(keep.units(item));
            let from = from_pack(&|item| book.page(item).recycles && spare(item) > 0)?;
            let to = slots.iter().position(|s| s.count == 0)?;
            let count = u32::from(pack[from].count).min(spare(pack[from].item)) as u16;
            Some((true, from as u8, to as u8, count))
        }
        Work::Research { sample, cost } => {
            let rc = &core.research;
            let paper =
                |s: &ItemStack| sim_core::research::blueprint_target(rc, *s) == Some(sample);
            if lit {
                return None;
            }
            let item = slots[TABLE_ITEM_SLOT];
            let coin = slots[TABLE_COIN_SLOT];
            if item.count > 0 && (paper(&item) || item.item != sample) {
                return take(TABLE_ITEM_SLOT, &item);
            }
            let done = pack.iter().any(paper);
            if !done && item.count == 0 {
                if let Some(from) = from_pack(&|i| i == sample) {
                    return Some((true, from as u8, TABLE_ITEM_SLOT as u8, 1));
                }
            }
            let have = if coin.item == rc.coin { coin.count } else { 0 };
            if !done && item.count > 0 && have < cost {
                let from = from_pack(&|i| i == rc.coin)?;
                let count = (cost - have).min(pack[from].count);
                return Some((true, from as u8, TABLE_COIN_SLOT as u8, count));
            }
            if coin.count > 0 && (done || item.count == 0) {
                return take(TABLE_COIN_SLOT, &coin);
            }
            None
        }
        Work::Shop => {
            // Its takings out first, then the wares in: onto their own
            // stack, or a free slot while another stays free for the next
            // buyer's junk.
            let junk = item_named(core, crate::agent::gate::JUNK)?;
            for (i, s) in slots.iter().enumerate() {
                if s.count > 0 && s.item == junk {
                    if let Some(shift) = take(i, s) {
                        return Some(shift);
                    }
                }
            }
            let free = slots.iter().filter(|s| s.count == 0).count();
            let spare = |item: u16| carried(core, item).saturating_sub(keep.units(item));
            let from = from_pack(&|item| crate::agent::shop::ware(core, item) && spare(item) > 0)?;
            let item = pack[from].item;
            let want = u32::from(pack[from].count).min(spare(item)) as u16;
            let (to, count) = land(slots, 0..slots.len(), item, want, cap(item))?;
            if slots[usize::from(to)].count == 0 && free <= 1 {
                return None;
            }
            Some((true, from as u8, to, count))
        }
    }
}

/// The device should be running: what it works on is in it (and, at a
/// research table, paid for).
pub fn should_run(work: Work, core: &ClientCore, book: &Book, slots: &[ItemStack]) -> bool {
    match work {
        Work::Cook => slots[input_slots(ARCH_FIRE)]
            .iter()
            .any(|s| s.count > 0 && raw(book, s.item)),
        Work::Warm => wants_warmth(core) && units(&slots[fuel_slots(ARCH_FIRE)], book.fuel()) > 0,
        Work::Recycle => slots
            .iter()
            .any(|s| s.count > 0 && book.page(s.item).recycles),
        Work::Research { sample, cost } => {
            let (item, coin) = (slots[TABLE_ITEM_SLOT], slots[TABLE_COIN_SLOT]);
            item.count == 1
                && item.item == sample
                && coin.item == core.research.coin
                && coin.count >= cost
        }
        // A machine is never switched: it sells while it stands.
        Work::Shop => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    Craft,
    Belt,
    Deploy,
    Open,
    Move,
    /// A switch, wanting it on or off.
    Switch(bool),
    /// A shop press, sent when the answers stood at this count.
    Offer(u32),
    Close,
}

/// One session at a device, with the body standing in reach of it: open,
/// move, switch, watch, switch off, shut.
#[derive(Clone, Copy, Debug)]
pub struct Session {
    at: OpAddr,
    want: Option<Wait>,
    waiting: Option<(Wait, u32)>,
    held: Option<u32>,
    moved: Option<(bool, u32)>,
    opened: bool,
    fresh: bool,
    moves: u8,
    tries: u8,
}

impl Session {
    pub fn new(at: OpAddr) -> Self {
        Self {
            at,
            want: None,
            waiting: None,
            held: None,
            moved: None,
            opened: false,
            fresh: false,
            moves: 0,
            tries: 0,
        }
    }

    pub fn at(&self) -> OpAddr {
        self.at
    }

    /// The device's container handle.
    pub fn key(&self) -> u32 {
        box_key(self.at.cx, self.at.cz, self.at.level, self.at.loc)
    }

    /// Nothing is in flight.
    pub fn at_checkpoint(&self) -> bool {
        self.waiting.is_none() && self.want.is_none()
    }

    /// The last turn's verb went out.
    pub fn sent(&mut self, tick: u32) {
        if let Some(w) = self.want.take() {
            self.waiting = Some((w, tick));
            match w {
                Wait::Move => {
                    self.moved = None;
                    self.moves = self.moves.saturating_add(1);
                }
                Wait::Open => self.fresh = false,
                _ => {}
            }
        }
    }

    /// A panel showed this device.
    pub fn on_panel(&mut self, handle: u32) {
        if handle == self.key() {
            self.fresh = true;
        }
    }

    /// A move landed or was refused.
    pub fn on_moved(&mut self, refused: bool, tick: u32) {
        if matches!(self.waiting, Some((Wait::Move, _))) {
            self.moved = Some((refused, tick));
        }
    }

    /// The next turn of the session.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        core: &ClientCore,
        seed: u64,
        haven: &Haven,
        body: &EntityState,
        hands: &Hands,
        book: &Book,
        work: Work,
        keep: &Keep,
        stats: &mut OvenStats,
        tick: u32,
    ) -> Tend {
        let turn = self.next(
            core, seed, haven, body, hands, book, work, keep, stats, tick,
        );
        self.want = match turn {
            Tend::Open { .. } => Some(Wait::Open),
            Tend::Move { .. } => Some(Wait::Move),
            Tend::Switch { .. } => {
                let lit = core
                    .ovens()
                    .is_lit(self.at.cx, self.at.cz, self.at.level, self.at.loc);
                Some(Wait::Switch(!lit))
            }
            Tend::Offer { .. } => Some(Wait::Offer(core.shop_last_result().0)),
            Tend::Close(_) => Some(Wait::Close),
            _ => None,
        };
        turn
    }

    #[allow(clippy::too_many_arguments)]
    fn next(
        &mut self,
        core: &ClientCore,
        seed: u64,
        haven: &Haven,
        body: &EntityState,
        hands: &Hands,
        book: &Book,
        work: Work,
        keep: &Keep,
        stats: &mut OvenStats,
        tick: u32,
    ) -> Tend {
        let (x, z) = (body.qx as f32 * POS_XZ_Q, body.qz as f32 * POS_XZ_Q);
        let at = self.at;
        let key = self.key();
        let look = Intent {
            look: Look::Point(aim_point(core, seed, haven, at, x, z)),
            ..Intent::IDLE
        };
        let open = core.cont_kind == CONT_BOX && core.cont_handle == key;
        let lit = core.ovens().is_lit(at.cx, at.cz, at.level, at.loc);
        if let Some((wait, since)) = self.waiting {
            let late = tick.wrapping_sub(since) >= VERDICT_TICKS;
            match wait {
                Wait::Open => {
                    if self.fresh && open {
                        self.waiting = None;
                        self.opened = true;
                        self.tries = 0;
                        stats.sessions += 1;
                    } else if late {
                        self.waiting = None;
                        self.tries += 1;
                    } else {
                        return Tend::Go(look);
                    }
                }
                Wait::Move => match self.moved {
                    Some((refused, when)) => {
                        if tick.wrapping_sub(when) < SETTLE_TICKS {
                            return Tend::Go(look);
                        }
                        self.waiting = None;
                        self.moved = None;
                        if refused {
                            self.tries += 1;
                        }
                    }
                    None if late => {
                        self.waiting = None;
                        self.tries += 1;
                    }
                    None => return Tend::Go(look),
                },
                // The lit set says when it caught (or went out); a research
                // table may land and go quiet before the news of its start.
                Wait::Switch(on) => {
                    if lit == on || late || (on && work.stops_itself() && self.landed(core, work)) {
                        self.waiting = None;
                        if lit != on && late {
                            self.tries += 1;
                        }
                    } else {
                        return Tend::Go(look);
                    }
                }
                Wait::Offer(seq) => {
                    let (now, answer) = core.shop_last_result();
                    if now != seq {
                        self.waiting = None;
                        if answer.is_some_and(|a| a.code != 0) {
                            self.tries += 1;
                        }
                    } else if late {
                        self.waiting = None;
                        self.tries += 1;
                    } else {
                        return Tend::Go(look);
                    }
                }
                Wait::Close => {
                    self.waiting = None;
                    return Tend::Done;
                }
                Wait::Craft | Wait::Belt | Wait::Deploy => self.waiting = None,
            }
        }
        if self.tries >= MAX_TRIES {
            return Tend::Fail(Why::Refused);
        }
        if self.opened && !open {
            // It was open and the server shut it: out of reach, or gone.
            return Tend::Fail(Why::Stuck);
        }
        if !self.opened {
            return if self.press(core, hands, x, z, tick) {
                Tend::Open { key, intent: look }
            } else {
                Tend::Go(look)
            };
        }
        if self.moves >= MAX_MOVES {
            return Tend::Close(look);
        }
        let slots = core.open_slots();
        if self.moves == 0 && in_use(core, work, slots, lit) {
            return Tend::Fail(Why::Refused);
        }
        if let Some((into, from, to, count)) = plan(work, core, book, slots, lit, keep) {
            if into {
                match work {
                    Work::Cook if raw(book, core.inv[usize::from(from)].item) => stats.laid += 1,
                    Work::Recycle => stats.recycled += 1,
                    _ => {}
                }
            } else {
                let s = slots[usize::from(from)];
                let page = book.page(s.item);
                if page.class == Class::Food && page.cooks == NO_ITEM {
                    stats.burnt += u64::from(count);
                } else if page.class == Class::Food {
                    stats.cooked += u64::from(count);
                }
                if sim_core::research::blueprint_target(&core.research, s).is_some() {
                    stats.papers += 1;
                }
            }
            return Tend::Move {
                key,
                into,
                from,
                to,
                count,
                intent: look,
            };
        }
        // A machine: its offers, once what moves has moved.
        if work == Work::Shop {
            return match crate::agent::shop::next_offer(core, key, slots) {
                crate::agent::shop::Next::Press(act) => Tend::Offer {
                    key,
                    act,
                    intent: look,
                },
                crate::agent::shop::Next::Wait => {
                    // The view comes with the open; one that never came is
                    // a try spent, and the panel shut at the last.
                    let since = *self.held.get_or_insert(tick);
                    if tick.wrapping_sub(since) >= VERDICT_TICKS {
                        self.held = None;
                        Tend::Close(look)
                    } else {
                        Tend::Go(look)
                    }
                }
                crate::agent::shop::Next::NotOurs => Tend::Fail(Why::Refused),
                crate::agent::shop::Next::Done => Tend::Close(look),
            };
        }
        let run = should_run(work, core, book, slots);
        let switch = (run && !lit) || (!run && lit && !work.stops_itself());
        if switch {
            return if self.press(core, hands, x, z, tick) {
                Tend::Switch { at, intent: look }
            } else {
                Tend::Go(look)
            };
        }
        if run || lit {
            // At work: watch it, and take off what it makes.
            return Tend::Go(look);
        }
        Tend::Close(look)
    }

    /// A research table has made the paper: it sits in the item slot.
    fn landed(&self, core: &ClientCore, work: Work) -> bool {
        let Work::Research { sample, .. } = work else {
            return false;
        };
        sim_core::research::blueprint_target(&core.research, core.cont[TABLE_ITEM_SLOT])
            == Some(sample)
    }

    /// The press at the device, once the eyes have settled on it for a
    /// moment and it is what a player's `E` (or the switch's key) would
    /// take. A device `E` will not take from here, settled on this long,
    /// counts a try.
    fn press(&mut self, core: &ClientCore, hands: &Hands, x: f32, z: f32, tick: u32) -> bool {
        let held = *self.held.get_or_insert(tick);
        let waited = tick.wrapping_sub(held);
        if waited >= HOLD_TICKS
            && hands.settled_on_point()
            && e_picks_by(core, x, z, hands.view().0, self.at, PRESS_SLACK_M)
        {
            self.held = None;
            return true;
        }
        if waited >= VERDICT_TICKS {
            self.held = None;
            self.tries += 1;
        }
        false
    }
}

fn ground_addr((cx, cz): (u16, u16)) -> OpAddr {
    OpAddr {
        cx,
        cz,
        level: 0,
        loc: LOC_PLANE,
    }
}

/// A cook or a recycle as a goal: to a device, putting one down when there
/// is none to go to, and a session there.
#[derive(Clone, Copy, Debug)]
pub struct DeviceJob {
    work: Work,
    /// The ground cell of the device this job works.
    device: Option<(u16, u16)>,
    /// The cell one was asked to go down on, and whether it did.
    placing: Option<(u16, u16)>,
    placed: bool,
    refused: [(u16, u16); SPOT_TRIES],
    spots: usize,
    want: Option<Wait>,
    waiting: Option<(Wait, u32)>,
    /// The device crafted for, and how many were held before.
    making: Option<(u16, u32)>,
    held: Option<u32>,
    deploy_refused: Option<u8>,
    session: Option<Session>,
    /// What a recycle leaves whole.
    keep: Keep,
    /// A warm-up begun in the Verdigris walks out to here before it puts
    /// a fire down.
    out: Option<[f32; 2]>,
    /// Nowhere in reach took the device (its own yard all round): it walks
    /// to this open cell first.
    yard: Option<(u16, u16)>,
}

impl DeviceJob {
    pub fn new(work: Work) -> Self {
        Self {
            work,
            device: None,
            placing: None,
            placed: false,
            refused: [(0, 0); SPOT_TRIES],
            spots: 0,
            want: None,
            waiting: None,
            making: None,
            held: None,
            deploy_refused: None,
            session: None,
            keep: Keep::NONE,
            out: None,
            yard: None,
        }
    }

    pub fn work(&self) -> Work {
        self.work
    }

    /// What a recycle leaves whole, from now on.
    pub fn keep(&mut self, keep: Keep) {
        self.keep = keep;
    }

    /// Nothing is in flight: switching now leaves at worst a panel open,
    /// which walking away shuts, and a device running, which runs down.
    pub fn at_checkpoint(&self) -> bool {
        self.waiting.is_none()
            && self.want.is_none()
            && self.session.is_none_or(|s| s.at_checkpoint())
    }

    /// The device this job put down, once the server said so.
    pub fn placed(&self) -> Option<(u16, u16)> {
        self.placed.then_some(self.device).flatten()
    }

    /// The last step's verb went out.
    pub fn sent(&mut self, tick: u32) {
        if let Some(w) = self.want.take() {
            self.waiting = Some((w, tick));
            if w == Wait::Deploy {
                self.deploy_refused = None;
            }
        } else if let Some(s) = self.session.as_mut() {
            s.sent(tick);
        }
    }

    /// A placement broadcast: the device went down where it was asked.
    pub fn on_placed(&mut self, cx: u16, cz: u16, level: u8, loc: u8, deploy: bool) {
        if deploy && level == 0 && loc == LOC_PLANE && self.placing == Some((cx, cz)) {
            self.placing = None;
            self.placed = true;
            self.device = Some((cx, cz));
        }
    }

    /// A deploy refusal, while a device is in flight.
    pub fn on_refused(&mut self, reason: u8) {
        if matches!(self.waiting, Some((Wait::Deploy, _))) {
            self.deploy_refused = Some(reason);
        }
    }

    /// A panel showed a container.
    pub fn on_panel(&mut self, handle: u32) {
        if let Some(s) = self.session.as_mut() {
            s.on_panel(handle);
        }
    }

    /// A move landed or was refused.
    pub fn on_moved(&mut self, refused: bool, tick: u32) {
        if let Some(s) = self.session.as_mut() {
            s.on_moved(refused, tick);
        }
    }

    /// The next step of the job. `go_to` is the device to go to when there
    /// is one (its own near here, or one seen); `avoid` the cells a new one
    /// may not go on.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        core: &mut ClientCore,
        seed: u64,
        haven: &Haven,
        body: &EntityState,
        hands: &Hands,
        route: &mut Route,
        book: &Book,
        go_to: Option<(u16, u16)>,
        avoid: impl Fn(u16, u16) -> bool,
        stats: &mut OvenStats,
        tick: u32,
    ) -> Tend {
        let step = self.next(
            core, seed, haven, body, hands, route, book, go_to, avoid, stats, tick,
        );
        self.want = match step {
            Tend::Craft { .. } => Some(Wait::Craft),
            Tend::Belt { .. } => Some(Wait::Belt),
            Tend::Deploy { .. } => Some(Wait::Deploy),
            _ => None,
        };
        if let Tend::Deploy { cx, cz, .. } = step {
            self.placing = Some((cx, cz));
        }
        step
    }

    #[allow(clippy::too_many_arguments)]
    fn next(
        &mut self,
        core: &mut ClientCore,
        seed: u64,
        haven: &Haven,
        body: &EntityState,
        hands: &Hands,
        route: &mut Route,
        book: &Book,
        go_to: Option<(u16, u16)>,
        avoid: impl Fn(u16, u16) -> bool,
        stats: &mut OvenStats,
        tick: u32,
    ) -> Tend {
        if !book.ready() {
            return Tend::Fail(Why::NotFound);
        }
        let work = self.work;
        let Some((row, item)) = device_row(core, work.device()) else {
            return Tend::Fail(Why::NoRecipe);
        };
        let (x, z) = (body.qx as f32 * POS_XZ_Q, body.qz as f32 * POS_XZ_Q);
        // What went out is waiting on its answer.
        if let Some((wait, since)) = self.waiting {
            let late = tick.wrapping_sub(since) >= VERDICT_TICKS;
            match wait {
                Wait::Craft => match self.making {
                    Some((made, before)) if carried(core, made) > before => {
                        self.waiting = None;
                        self.making = None;
                    }
                    // It takes its craft time: waited for, up to a point.
                    _ if tick.wrapping_sub(since) < VERDICT_TICKS + 10 * TICK_HZ => {
                        return Tend::Go(Intent::IDLE);
                    }
                    _ => return Tend::Fail(Why::NoAnswer),
                },
                Wait::Belt => {
                    if (0..HOTBAR_SLOTS).any(|i| core.inv[i].count > 0 && core.inv[i].item == item)
                    {
                        self.waiting = None;
                    } else if late {
                        return Tend::Fail(Why::NoAnswer);
                    } else {
                        return Tend::Go(Intent::IDLE);
                    }
                }
                Wait::Deploy => {
                    if self.placed {
                        self.waiting = None;
                        stats.placed += 1;
                    } else if let Some(reason) = self.deploy_refused.take() {
                        self.waiting = None;
                        if u32::from(reason) == REFUSE_D_COST {
                            return Tend::Fail(Why::MissingInputs);
                        }
                        // The ground, the reach or a claim spoiled this
                        // spot: another one.
                        if let Some(cell) = self.placing.take() {
                            if self.spots < SPOT_TRIES {
                                self.refused[self.spots] = cell;
                            }
                        }
                        self.spots += 1;
                        if self.spots >= SPOT_TRIES {
                            return Tend::Fail(Why::NoSpot);
                        }
                    } else if late {
                        return Tend::Fail(Why::NoAnswer);
                    } else {
                        return Tend::Go(Intent::IDLE);
                    }
                }
                _ => self.waiting = None,
            }
        }
        // A device: the one this job works, the one to go to, or one put
        // down now.
        let device = self
            .device
            .filter(|&d| stands(core, work, d))
            .or_else(|| go_to.filter(|&d| stands(core, work, d)));
        let Some(device) = device else {
            // It went out of the world under the session; or it is a
            // research table, which is THE GATE's or one standing, never
            // one put down.
            if self.session.is_some() || matches!(work, Work::Research { .. }) {
                return Tend::Fail(Why::NotFound);
            }
            // A fire in the Verdigris mends nobody: out of it first.
            if work == Work::Warm && self.placing.is_none() && verdigris(core, haven, x, z) {
                let out = *self
                    .out
                    .get_or_insert_with(|| out_of_verdigris(core, haven, x, z));
                return match route.to(core, body, out, 2.0, false, tick) {
                    step @ Step::Walk { .. } => Tend::Go(step.walk().unwrap_or(Intent::IDLE)),
                    Step::Blocked => Tend::Fail(route.blocked_why()),
                    // Still in it at the end of the walk: the spread outran it.
                    Step::Arrived => Tend::Fail(Why::NoSpot),
                    Step::Wait => Tend::Go(Intent::walk(yaw_toward(out[0] - x, out[1] - z))),
                };
            }
            let warm = work == Work::Warm;
            let avoid = |cx: u16, cz: u16| {
                avoid(cx, cz)
                    || (warm && {
                        let (mx, mz) = cell_center(cx, cz);
                        verdigris(core, haven, mx, mz)
                    })
            };
            if let Some(tend) =
                self.put_down(core, seed, haven, body, hands, row, item, avoid, tick)
            {
                return tend;
            }
            // Its own yard all round (or nothing but floor): out to the
            // nearest open cell, then put it down there.
            let Some((cx, cz)) = self.yard else {
                return Tend::Fail(Why::NoSpot);
            };
            let (mx, mz) = cell_center(cx, cz);
            return match route.to(core, body, [mx, mz], PUT_FAR_M - 1.0, false, tick) {
                step @ Step::Walk { .. } => Tend::Go(step.walk().unwrap_or(Intent::IDLE)),
                Step::Blocked => Tend::Fail(route.blocked_why()),
                // There, and still nothing in reach takes it.
                Step::Arrived => Tend::Fail(Why::NoSpot),
                Step::Wait => Tend::Go(Intent::walk(yaw_toward(mx - x, mz - z))),
            };
        };
        self.device = Some(device);
        // Beside it, at arm's length.
        let (mx, mz) = cell_center(device.0, device.1);
        let d = (mx - x).hypot(mz - z);
        let session = self
            .session
            .get_or_insert_with(|| Session::new(ground_addr(device)));
        if !session.opened && (d - STAND_M).abs() > STAND_SLACK_M {
            self.held = None;
            let (ux, uz) = if d > f32::EPSILON {
                ((x - mx) / d, (z - mz) / d)
            } else {
                (1.0, 0.0)
            };
            let spot = [mx + ux * STAND_M, mz + uz * STAND_M];
            return match route.to(core, body, spot, 0.5, false, tick) {
                step @ Step::Walk { .. } => Tend::Go(step.walk().unwrap_or(Intent::IDLE)),
                Step::Blocked => Tend::Fail(route.blocked_why()),
                Step::Arrived | Step::Wait => {
                    Tend::Go(Intent::walk(yaw_toward(spot[0] - x, spot[1] - z)))
                }
            };
        }
        let keep = self.keep;
        session.step(
            core, seed, haven, body, hands, book, work, &keep, stats, tick,
        )
    }

    /// Put the device down in front of the body: crafted first from the
    /// pack (a fire pit; a recycler is made at a bench, by the craft goal),
    /// onto the belt, held up while the eyes find the spot. `None`: nowhere
    /// in reach takes it, and `yard` is the cell to walk to, if any.
    #[allow(clippy::too_many_arguments)]
    fn put_down(
        &mut self,
        core: &ClientCore,
        seed: u64,
        haven: &Haven,
        body: &EntityState,
        hands: &Hands,
        row: u16,
        item: u16,
        avoid: impl Fn(u16, u16) -> bool,
        tick: u32,
    ) -> Option<Tend> {
        if carried(core, item) == 0 {
            let Some((recipe, ..)) = recipe_for(core, item, &Stations::NONE) else {
                return Some(Tend::Fail(Why::NoRecipe));
            };
            // A full pack drops what is made at the feet, where the wait
            // for it never sees it (#573).
            if !craft_fits(core, recipe, 1) {
                return Some(Tend::Fail(Why::PackFull));
            }
            self.making = Some((item, 0));
            return Some(Tend::Craft { recipe });
        }
        let Some(slot) =
            (0..HOTBAR_SLOTS).find(|&i| core.inv[i].count > 0 && core.inv[i].item == item)
        else {
            return Some(match belt_move(core, item) {
                Some((from, to, count)) => Tend::Belt { from, to, count },
                None => Tend::Fail(Why::MissingInputs),
            });
        };
        let refused = &self.refused[..self.spots.min(SPOT_TRIES)];
        let cell = self
            .placing
            .or_else(|| put_cell(core, seed, haven, body, refused, &avoid));
        let Some((cx, cz)) = cell else {
            // Nowhere in reach: the nearest open cell further off, to walk
            // to (`None` out).
            if self.yard.is_none() {
                let (x, z) = (body.qx as f32 * POS_XZ_Q, body.qz as f32 * POS_XZ_Q);
                self.yard = open_cell(
                    core,
                    seed,
                    haven,
                    body,
                    refused,
                    &avoid,
                    OPEN_CELLS,
                    (0.0, f32::MAX),
                    (x, z),
                );
            }
            return None;
        };
        let (mx, mz) = cell_center(cx, cz);
        let intent = Intent {
            look: Look::Point([mx, sim_core::terrain::ground(seed, haven, mx, mz), mz]),
            sel: Some(slot as u8),
            ..Intent::IDLE
        };
        let held = *self.held.get_or_insert(tick);
        if tick.wrapping_sub(held) >= HOLD_TICKS && hands.settled_on_point() {
            self.held = None;
            return Some(Tend::Deploy {
                row,
                cx,
                cz,
                intent,
            });
        }
        Some(Tend::Go(intent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::wiki::{Rules, SOURCES};

    /// The shipped rules and a client holding the shipped catalog.
    fn shipped() -> (Box<ClientCore>, Book, impl Fn(&str) -> u16) {
        let content = content::Content::from_sources(&SOURCES).unwrap();
        let baked = crate::net::bake_all(&content).unwrap();
        let rules = Rules::from_content(&content).unwrap();
        let mut book = Book::EMPTY;
        book.learn(&rules, &baked.catalog);
        let mut core = Box::new(ClientCore::new(1, 1, 0));
        core.catalog = baked.catalog;
        core.research = baked.research;
        let ids: Vec<(String, u16)> = content
            .items
            .iter()
            .map(|i| (i.id.clone(), content.item_index(&i.id).unwrap()))
            .collect();
        let id = move |name: &str| ids.iter().find(|(n, _)| n == name).unwrap().1;
        (core, book, id)
    }

    fn stack(item: u16, count: u16) -> ItemStack {
        ItemStack {
            item,
            count,
            ..Default::default()
        }
    }

    /// Off the fire first whatever is done or out of its band; then wood
    /// into the fuel slot; then meat onto the grill, up to the load; then
    /// nothing.
    #[test]
    fn a_cook_takes_off_the_done_then_fuels_then_lays_meat_on_the_grill() {
        let (mut core, book, id) = shipped();
        let (raw_meat, cooked, wood) =
            (id("item.raw_meat"), id("item.cooked_meat"), id("item.wood"));
        assert!(raw(&book, raw_meat) && !raw(&book, cooked) && !raw(&book, wood));
        core.inv[HOTBAR_SLOTS] = stack(raw_meat, 10);
        core.inv[HOTBAR_SLOTS + 1] = stack(wood, 100);
        let mut fire = [ItemStack::default(); sim_core::limits::STATION_SLOTS];
        fire[3] = stack(cooked, 1);
        fire[5] = stack(raw_meat, 1);
        let plan = |core: &ClientCore, fire: &[ItemStack]| {
            plan(Work::Cook, core, &book, fire, true, &Keep::NONE)
        };
        // The cooked piece comes off, into the pack, and so does meat left
        // where the grill is not.
        let (into, from, _, count) = plan(&core, &fire).unwrap();
        assert_eq!((into, from, count), (false, 3, 1));
        fire[3] = ItemStack::default();
        let (into, from, _, count) = plan(&core, &fire).unwrap();
        assert_eq!((into, from, count), (false, 5, 1));
        fire[5] = ItemStack::default();
        // No wood on: a load of it, into the fuel slot.
        let (into, from, to, count) = plan(&core, &fire).unwrap();
        assert_eq!(
            (into, usize::from(from), usize::from(to), count),
            (true, HOTBAR_SLOTS + 1, 0, FUEL_LOAD)
        );
        fire[0] = stack(wood, count);
        // Then the meat, onto the grill, a load of it.
        let (into, from, to, count) = plan(&core, &fire).unwrap();
        assert_eq!(
            (into, usize::from(from), usize::from(to), count),
            (true, HOTBAR_SLOTS, 1, COOK_LOAD)
        );
        fire[1] = stack(raw_meat, count);
        assert_eq!(plan(&core, &fire), None, "the grill is loaded");
        assert!(should_run(Work::Cook, &core, &book, &fire));
    }

    /// A warm-up keeps only wood in the fire, runs while the body is cold
    /// or hurt enough to mend there, and is put out once it is neither.
    #[test]
    fn a_warm_up_burns_wood_while_the_body_is_cold_or_mending() {
        let (mut core, book, id) = shipped();
        let (raw_meat, wood, charcoal) =
            (id("item.raw_meat"), id("item.wood"), id("item.charcoal"));
        (core.food, core.max_food, core.water, core.max_water) = (100, 100, 100, 100);
        (core.hp, core.hp_max) = (100, 100);
        core.inv[HOTBAR_SLOTS] = stack(wood, 40);
        assert!(!wants_warmth(&core), "warm and whole");
        core.cold_pct = 40;
        assert!(wants_warmth(&core));
        assert!(can_tend(&core, &book, Work::Warm, true, &Keep::NONE));
        let mut fire = [ItemStack::default(); sim_core::limits::STATION_SLOTS];
        fire[1] = stack(raw_meat, 2);
        // What a cook left comes off; then a load of wood goes in.
        let (into, from, ..) = plan(Work::Warm, &core, &book, &fire, false, &Keep::NONE).unwrap();
        assert_eq!((into, from), (false, 1));
        fire[1] = ItemStack::default();
        let (into, _, to, count) =
            plan(Work::Warm, &core, &book, &fire, false, &Keep::NONE).unwrap();
        assert_eq!((into, usize::from(to), count), (true, 0, FUEL_LOAD));
        fire[0] = stack(wood, count);
        // The charcoal the burning makes stays in the output.
        fire[2] = stack(charcoal, 5);
        assert_eq!(
            plan(Work::Warm, &core, &book, &fire, true, &Keep::NONE),
            None
        );
        assert!(should_run(Work::Warm, &core, &book, &fire));
        // Warm again: it is put out. Badly hurt and fed: it stays lit.
        core.cold_pct = 0;
        assert!(!should_run(Work::Warm, &core, &book, &fire));
        core.hp = 40;
        assert!(should_run(Work::Warm, &core, &book, &fire));
    }

    /// A warm-up with no fire to hand crafts one; at a full pack that
    /// fire would fall at its feet, so it says the pack is full instead of
    /// waiting on it (#573).
    #[test]
    fn a_warm_up_at_a_full_pack_does_not_craft_its_fire() {
        let (mut core, _, id) = shipped();
        let content = content::Content::from_sources(&SOURCES).unwrap();
        core.recipes = crate::net::bake_all(&content).unwrap().craft;
        core.recipes_have = core.recipes.recipe_count;
        let (wood, stone) = (id("item.wood"), id("item.stone"));
        let haven = *core.island().1.haven;
        let hands = Hands::new(Default::default());
        let body = EntityState::default();
        let put = |core: &ClientCore| {
            DeviceJob::new(Work::Warm).put_down(
                core,
                1,
                &haven,
                &body,
                &hands,
                0,
                id("item.fire_pit"),
                |_, _| false,
                0,
            )
        };
        core.inv[HOTBAR_SLOTS] = stack(wood, 1000);
        assert!(
            matches!(put(&core), Some(Tend::Craft { .. })),
            "room for it"
        );
        for i in 0..INV_SLOTS {
            if i != HOTBAR_SLOTS {
                core.inv[i] = stack(stone, 1);
            }
        }
        assert!(matches!(put(&core), Some(Tend::Fail(Why::PackFull))));
    }

    /// The Verdigris' heart is no place to warm up and mend; the walk out
    /// of it ends on clear ground, on the way to the town.
    #[test]
    fn a_warm_up_walks_out_of_the_verdigris() {
        let (mut core, ..) = shipped();
        let haven = *core.island().1.haven;
        let (hx, hz) = sim_core::terrain::FEL_HEART;
        let (wx, wz) = sim_core::blight::ward_centre(&haven);
        assert!(verdigris(&core, &haven, hx, hz));
        assert!(!verdigris(&core, &haven, wx, wz));
        let [ox, oz] = out_of_verdigris(&core, &haven, hx, hz);
        assert!(!verdigris(&core, &haven, ox, oz));
        assert!((ox - wx).hypot(oz - wz) < (hx - wx).hypot(hz - wz));
    }

    /// Standing in its own yard, where no fire may go (#586): the warm-up
    /// walks out to the nearest open cell and puts the pit down there,
    /// rather than failing on the spot.
    #[test]
    fn a_warm_up_in_its_own_yard_walks_out_to_put_the_fire_down() {
        let (mut core, book, id) = shipped();
        let pit = id("item.fire_pit");
        core.deploy_defs.defs[0].item = pit;
        core.deploy_defs.defs[0].hp = 50;
        core.deploy_defs.def_count = 1;
        core.deploy_defs_have = 1;
        core.inv[0] = stack(pit, 1);
        let (seed, haven) = {
            let (seed, occ) = core.island();
            (seed, *occ.haven)
        };
        // Open ground all round some cell.
        let open = |cx: u16, cz: u16| {
            (-4..=4).all(|dz: i32| {
                (-4..=4).all(|dx: i32| {
                    let (x, z) = (i32::from(cx) + dx, i32::from(cz) + dz);
                    foundation_goes(seed, &haven, x as u16, z as u16)
                })
            })
        };
        let (bx, bz) = (100..MAX_BUILD_COORD as u16 - 100)
            .step_by(37)
            .flat_map(|cz| {
                (100..MAX_BUILD_COORD as u16 - 100)
                    .step_by(37)
                    .map(move |cx| (cx, cz))
            })
            .find(|&(cx, cz)| open(cx, cz))
            .expect("open ground somewhere");
        // Its yard: the plot and round it, as `near_plot` has it.
        let yard = |cx: u16, cz: u16| {
            (i32::from(cx) - i32::from(bx)).abs() <= 2 && (i32::from(cz) - i32::from(bz)).abs() <= 2
        };
        let at = |x: f32, z: f32| EntityState {
            qx: (x / POS_XZ_Q) as i32,
            qy: (sim_core::terrain::ground(seed, &haven, x, z) / sim_core::movement::POS_Y_Q)
                as i32,
            qz: (z / POS_XZ_Q) as i32,
            ..EntityState::default()
        };
        let (mx, mz) = cell_center(bx, bz);
        let hands = Hands::new(Default::default());
        let mut route = Route::new();
        let mut stats = OvenStats::default();
        let mut job = DeviceJob::new(Work::Warm);
        let mut step = |core: &mut ClientCore, job: &mut DeviceJob, body: &EntityState| {
            job.step(
                core, seed, &haven, body, &hands, &mut route, &book, None, yard, &mut stats, 1,
            )
        };
        let tend = step(&mut core, &mut job, &at(mx, mz));
        assert!(
            matches!(tend, Tend::Go(i) if i != Intent::IDLE),
            "walks out of its yard, not {tend:?}"
        );
        let (ox, oz) = job.yard.expect("an open cell to walk to");
        assert!(!yard(ox, oz));
        // At the walk's end, the pit is held up over a cell outside the yard.
        let (cx, cz) = cell_center(ox, oz);
        let d = (cx - mx).hypot(cz - mz);
        let reach = PUT_FAR_M - 1.0;
        let there = at(cx + (mx - cx) / d * reach, cz + (mz - cz) / d * reach);
        let there = EntityState {
            yaw: yaw_toward(cx - mx, cz - mz),
            ..there
        };
        match step(&mut core, &mut job, &there) {
            Tend::Go(Intent {
                look: Look::Point([lx, _, lz]),
                ..
            }) => assert!(!yard(build_cell_of(lx) as u16, build_cell_of(lz) as u16)),
            tend => panic!("holds the pit up over open ground, not {tend:?}"),
        }
    }

    /// Meat, wood and a fire to cook on: a cook can go; no wood, no meat,
    /// or no way to a fire, it cannot.
    #[test]
    fn a_cook_wants_meat_fuel_and_a_fire() {
        let (mut core, book, id) = shipped();
        let (raw_meat, wood, pit) = (id("item.raw_meat"), id("item.wood"), id("item.fire_pit"));
        let can = |core: &ClientCore| can_tend(core, &book, Work::Cook, false, &Keep::NONE);
        assert!(!can(&core), "nothing to cook");
        core.inv[HOTBAR_SLOTS] = stack(raw_meat, 5);
        assert!(!can(&core), "no wood");
        core.inv[HOTBAR_SLOTS + 1] = stack(wood, FUEL_MIN as u16);
        // The recipe table has not arrived, so wood alone makes no pit.
        assert!(!can(&core), "no fire to cook on");
        assert!(
            can_tend(&core, &book, Work::Cook, true, &Keep::NONE),
            "one near"
        );
        core.inv[HOTBAR_SLOTS + 2] = stack(pit, 1);
        // Its deploy row has not arrived either: no fire it knows of.
        assert!(!can(&core));
        core.deploy_defs.defs[0].item = pit;
        core.deploy_defs.defs[0].hp = 50;
        core.deploy_defs.def_count = 1;
        core.deploy_defs_have = 1;
        assert!(can(&core));
    }

    /// A recycle takes off what came apart first, then puts in each stack
    /// that comes apart, whole; it runs while one is in.
    #[test]
    fn a_recycle_takes_off_the_scrap_then_feeds_whole_stacks() {
        let (mut core, book, id) = shipped();
        let (gears, junk, wood) = (id("item.gears"), id("item.junk"), id("item.wood"));
        assert!(book.page(gears).recycles && !book.page(wood).recycles);
        core.inv[HOTBAR_SLOTS] = stack(wood, 10);
        core.inv[HOTBAR_SLOTS + 1] = stack(gears, 3);
        let mut rec = [ItemStack::default(); sim_core::limits::STATION_SLOTS];
        rec[2] = stack(junk, 7);
        let (into, from, _, count) =
            plan(Work::Recycle, &core, &book, &rec, true, &Keep::NONE).unwrap();
        assert_eq!((into, from, count), (false, 2, 7));
        rec[2] = ItemStack::default();
        assert!(!should_run(Work::Recycle, &core, &book, &rec));
        let (into, from, to, count) =
            plan(Work::Recycle, &core, &book, &rec, false, &Keep::NONE).unwrap();
        assert_eq!(
            (into, usize::from(from), count),
            (true, HOTBAR_SLOTS + 1, 3)
        );
        rec[usize::from(to)] = stack(gears, 3);
        core.inv[HOTBAR_SLOTS + 1] = ItemStack::default();
        assert_eq!(
            plan(Work::Recycle, &core, &book, &rec, true, &Keep::NONE),
            None
        );
        assert!(should_run(Work::Recycle, &core, &book, &rec));
        assert_eq!(held_for(Work::Recycle, &core, &book, &Keep::NONE), 0);
    }

    /// What the gear still to be made takes stays whole: only the units
    /// past it go in, and with none past it nothing does.
    #[test]
    fn a_recycle_leaves_the_kept_salvage_whole() {
        let (mut core, book, id) = shipped();
        let (gears, rope) = (id("item.gears"), id("item.rope"));
        core.inv[HOTBAR_SLOTS] = stack(rope, 2);
        core.inv[HOTBAR_SLOTS + 1] = stack(gears, 3);
        let mut keep = Keep::NONE;
        keep.add(rope, 2);
        keep.at_least(gears, 2);
        keep.at_least(gears, 1);
        assert_eq!((keep.units(rope), keep.units(gears)), (2, 2));
        assert_eq!(held_for(Work::Recycle, &core, &book, &keep), 1);
        let rec = [ItemStack::default(); sim_core::limits::STATION_SLOTS];
        let (into, from, _, count) = plan(Work::Recycle, &core, &book, &rec, false, &keep).unwrap();
        assert_eq!(
            (into, usize::from(from), count),
            (true, HOTBAR_SLOTS + 1, 1)
        );
        core.inv[HOTBAR_SLOTS + 1] = stack(gears, 2);
        assert_eq!(plan(Work::Recycle, &core, &book, &rec, false, &keep), None);
        assert!(!can_tend(&core, &book, Work::Recycle, true, &keep));
    }

    /// A research puts one unit of the sample in the item slot and its
    /// price in the coin slot, runs, and the paper and the coin left over
    /// come out.
    #[test]
    fn a_research_loads_one_sample_and_its_price_then_takes_the_paper() {
        let (mut core, book, id) = shipped();
        let (revolver, junk) = (id("item.revolver"), id("item.junk"));
        let rc = core.research;
        let cost = rc.row_for(revolver).unwrap().cost;
        assert_eq!(rc.coin, junk);
        let work = Work::Research {
            sample: revolver,
            cost,
        };
        core.inv[HOTBAR_SLOTS] = stack(revolver, 1);
        core.inv[HOTBAR_SLOTS + 1] = stack(junk, 100);
        let mut table = [ItemStack::default(); sim_core::limits::STATION_SLOTS];
        let (into, from, to, count) = plan(work, &core, &book, &table, false, &Keep::NONE).unwrap();
        assert_eq!(
            (into, usize::from(from), usize::from(to), count),
            (true, HOTBAR_SLOTS, TABLE_ITEM_SLOT, 1)
        );
        table[TABLE_ITEM_SLOT] = stack(revolver, 1);
        core.inv[HOTBAR_SLOTS] = ItemStack::default();
        let (into, from, to, count) = plan(work, &core, &book, &table, false, &Keep::NONE).unwrap();
        assert_eq!(
            (into, usize::from(from), usize::from(to), count),
            (true, HOTBAR_SLOTS + 1, TABLE_COIN_SLOT, cost)
        );
        table[TABLE_COIN_SLOT] = stack(junk, cost);
        assert_eq!(plan(work, &core, &book, &table, false, &Keep::NONE), None);
        assert!(should_run(work, &core, &book, &table));
        // Running: nothing moves. Landed: the paper comes out.
        assert_eq!(plan(work, &core, &book, &table, true, &Keep::NONE), None);
        table[TABLE_ITEM_SLOT] = sim_core::research::blueprint_of(&rc, revolver);
        table[TABLE_COIN_SLOT] = ItemStack::default();
        let (into, from, ..) = plan(work, &core, &book, &table, false, &Keep::NONE).unwrap();
        assert_eq!((into, usize::from(from)), (false, TABLE_ITEM_SLOT));
        assert!(!should_run(work, &core, &book, &table));
    }

    /// What goes to the table: a found thing with no blueprint and the junk
    /// for it, the cheapest first. One the bench's tree would teach for the
    /// same junk is kept for use, unless a second is carried; a table found
    /// busy is somebody else's, and paper left in an idle one is anybody's.
    #[test]
    fn a_research_takes_what_the_tree_cannot_teach_and_leaves_a_busy_table() {
        let (mut core, _, id) = shipped();
        let content = content::Content::from_sources(&SOURCES).unwrap();
        core.recipes = crate::net::bake_all(&content).unwrap().craft;
        core.recipes_have = core.recipes.recipe_count;
        core.research_have = core.research.row_count;
        let (revolver, hammer, satchel, junk) = (
            id("item.revolver"),
            id("item.hammer_salvaged"),
            id("item.satchel_charge"),
            id("item.junk"),
        );
        let cost = |item| core.research.row_for(item).unwrap().cost;
        let (revolver_cost, satchel_cost) = (cost(revolver), cost(satchel));
        assert!(revolver_cost < satchel_cost);
        core.inv[HOTBAR_SLOTS] = stack(satchel, 1);
        core.inv[HOTBAR_SLOTS + 1] = stack(junk, revolver_cost - 1);
        assert_eq!(research(&core, 0), None, "too little junk");
        core.inv[HOTBAR_SLOTS + 1] = stack(junk, satchel_cost);
        assert_eq!(
            research(&core, 0),
            Some(Work::Research {
                sample: satchel,
                cost: satchel_cost
            })
        );
        // Cheapest first; and the revolver's tree parent is unlearned, so
        // it goes to the table whatever bench this body has.
        core.inv[HOTBAR_SLOTS + 2] = stack(revolver, 1);
        let paper = Some(Work::Research {
            sample: revolver,
            cost: revolver_cost,
        });
        assert_eq!(research(&core, 0), paper);
        assert_eq!(research(&core, 3), paper);
        // A salvaged hammer, the first tree's root: the tree teaches it at
        // the bench this body has, so the one it carries is kept; with no
        // bench, or a spare, it goes.
        core.inv[HOTBAR_SLOTS] = stack(hammer, 1);
        core.inv[HOTBAR_SLOTS + 2] = ItemStack::default();
        assert_eq!(research(&core, 3), None);
        assert_eq!(for_paper(&core, 3, hammer), None);
        assert!(research(&core, 0).is_some() && for_paper(&core, 0, hammer).is_some());
        core.inv[HOTBAR_SLOTS + 3] = stack(hammer, 1);
        assert!(research(&core, 3).is_some());
        // Somebody's revolver in the table, or the table running: theirs.
        let work = Work::Research {
            sample: hammer,
            cost: cost(hammer),
        };
        let mut table = [ItemStack::default(); sim_core::limits::STATION_SLOTS];
        assert!(!in_use(&core, work, &table, false));
        assert!(in_use(&core, work, &table, true));
        table[TABLE_ITEM_SLOT] = stack(revolver, 1);
        assert!(in_use(&core, work, &table, false));
        table[TABLE_ITEM_SLOT] = sim_core::research::blueprint_of(&core.research, hammer);
        assert!(!in_use(&core, work, &table, false));
        // Paper left in an idle, unpaid table is anybody's; junk beside it
        // is somebody's.
        table[TABLE_ITEM_SLOT] = sim_core::research::blueprint_of(&core.research, satchel);
        assert!(!in_use(&core, work, &table, false));
        table[TABLE_COIN_SLOT] = stack(junk, 5);
        assert!(in_use(&core, work, &table, false));
        table[TABLE_ITEM_SLOT] = ItemStack::default();
        assert!(
            in_use(&core, work, &table, false),
            "junk loaded, sample to come"
        );
    }
}
