//! Ovens — the campfire and the furnace, which are one thing (oven v0,
//! DECISIONS.md §open). A placed `ARCH_FIRE` or `ARCH_FURNACE` deployable
//! is a container that **burns**: it holds fuel and inputs in the same
//! box store a storage box uses, a use press lights or snuffs it, and
//! while it is lit a bounded sweep spends fuel, banks the fuel's
//! byproduct, and advances one cook row per occupied slot.
//!
//! **One class for both, and that is the reference's own shape.** Every
//! cooking hook in `reference/rust-systems.txt` hangs off a single
//! `BaseOven` — `OnOvenToggle SVSwitch(…)`, `OnOvenStart StartCooking()`,
//! `OnOvenCook Cook(Single)`, `OnFuelConsume ConsumeFuel(Item,
//! ItemModBurnable)` — and the campfire, the furnace and every later
//! cooker are that class with different data. So the archetype here is a
//! *content* discriminator on a cook row and never a second code path:
//! what separates a fire from a furnace is which rows name it.
//!
//! Model v0 (proposed defaults, DECISIONS.md §open "oven v0"):
//! - **The contents are a box.** An oven's slots live in `deploy.rs`'s
//!   `BoxStore`, so `CONT_BOX` addresses it, the open/move/sync verbs
//!   work unchanged, and no wire field was invented for a second kind of
//!   container. The oven's *state* rides an index-aligned array beside
//!   it, exactly as `bag_ready` rides beside the deploy records and for
//!   the same reason: `DeployRec` is what the deploy-sync packet mirrors,
//!   so a burn timer may not ride on it.
//! - **A use press is the switch** (`world.rs` routes `Command::Use` by
//!   address). Lighting needs fuel already inside — the reference's
//!   ignite is not a fuel grant — and refuses with `REFUSE_D_FUEL`
//!   otherwise. Snuffing always works. An oven that runs out of fuel
//!   snuffs itself, with the same event and no actor.
//! - **Only fuel and inputs go in.** A move into an oven that names
//!   anything else refuses (`inventory::REFUSE_M_OVEN`). That is the
//!   reference's 2025 rule ("you'll no longer be able to store non
//!   cooking/smelting-related items inside your cooking deployables"),
//!   and it is what keeps a 100-wood campfire from being a cheaper
//!   storage box than the 100-wood box that exists to be one.
//! - **The byproduct is banked, not rolled.** The reference gives ~75% of
//!   a charcoal per wood by chance; a chance is an RNG draw in the tick
//!   and this crate would rather carry an integer. `byproduct_pct` is
//!   added to a per-oven accumulator each fuel unit and pays one unit per
//!   100, so a hundred wood yields exactly the reference's expectation
//!   with nothing random in the hash.
//! - **Output lands in the oven**, topping up its own slots the way a
//!   pickup tops up an inventory. An oven with no room keeps what it has:
//!   the conversion does not run, the progress stays where it is, and
//!   nothing is destroyed. (`inv_add`'s take-what-fits is wrong here for
//!   the reason `inventory.rs` gives — a half-applied conversion is a
//!   dupe or a loss depending on which half you count.)
//!
//! **The recycler is the third one, and it is the same class again**
//! (recycler v0, `DECISIONS.md` §open). `ARCH_RECYCLER` holds items, takes
//! a use press, and advances on this sweep — what it does not do is burn,
//! so the fuel half of a step runs only for the archetypes that
//! [`OvenState::burns`]. Two deltas, both small, and both bought
//! deliberately rather than by writing a second module:
//! - **No fuel.** A recycler lights on a press with nothing laid in it,
//!   because there is nothing to lay. `accepts` therefore refuses wood at
//!   a recycler: an archetype that cannot burn must not become a wood
//!   chest by inheriting the fuel clause.
//! - **More than one output per conversion.** A `CookRow` pays `count`
//!   units now, and **every row sharing an (archetype, input) fires
//!   together** — that is what makes a gear worth metal *and* coin without
//!   a second table. The bake holds such rows to one `seconds`
//!   (`validate::structural`), because the timer belongs to the slot; and
//!   the whole conversion is applied to a scratch copy and committed only
//!   if all of it fits, since with two outputs the half-applied case is
//!   reachable rather than theoretical (`inventory.rs`: a half-applied
//!   move is a dupe or a loss depending on which half you count).
//!
//! **What the recycler pays is content, and that is the point.** Nothing
//! here knows the difference between paying metal and paying a coin, so
//! arming the economy's first faucet (`ALPHA.md` A2 — an operator act) is
//! a row in `content/cooking.toml` and not a line in this file.
//!
//! **The camp fire's slots are Rust's** (operator, 2026-10-02: *"lets make
//! the camp fire more like rust"*). Rust's `BaseOven` numbers its slots
//! `fuelSlots`, then `inputSlots`, then `outputSlots`, and its camp fire is
//! 1 + 1 + 2: a log in the fire, one thing on the grill, and two slots for
//! what comes off it. [`layout`] is that table. Fuel burns only from the
//! fuel slot, only the input slot cooks, and what a cook or a burn makes
//! lands in the output slots — so cooked meat comes off the grill and stays
//! cooked, and it burns only if it is put back on (the burnt row is still a
//! cook row). Each slot takes only what it is for ([`slot_takes`]). An
//! archetype with no layout (the furnace, the recycler) is the unsectioned
//! box it always was: every slot takes whatever the converter accepts.
//!
//! A lit fire's warmth and comfort are `exposure.rs`'s (`World::near_fire`
//! reads this module's lit bit). No spoilage clock. The furnace smelts ore
//! here (its `cooking.toml` rows) and the station-gated craft rows in
//! `content/recipes.toml` still work too.

use core::ops::Range;

use crate::deploy::{
    box_slots, Deploys, ARCH_CATCHER, ARCH_FIRE, ARCH_FURNACE, ARCH_GENERATOR, ARCH_PLANTER,
    ARCH_RECYCLER,
};
use crate::gather::{GatherContent, ItemStack};
use crate::limits::{BOX_SLOTS, MAX_COOK_ROWS, STATION_SLOTS};
use crate::world::{EventQueue, EV_OVEN};

/// What an item is to a converter: which of its sections take it. Bits,
/// because one item can be two things — cooked meat is what a fire makes
/// (an output) and what it burns further (an input).
pub const ROLE_FUEL: u8 = 1;
pub const ROLE_INPUT: u8 = 2;
pub const ROLE_OUTPUT: u8 = 4;

/// The converters whose roles the item catalog carries, in the order their
/// three-bit groups are packed ([`CookContent::packed_roles`]).
///
/// Five groups are fifteen bits, and the catalog's `ItemRow::oven` is a
/// `u16`: a sixth converter overflows it and widens that field (a wire
/// turn), which the assert below refuses to let happen silently.
pub const ROLE_ARCHES: [u8; 5] = [
    ARCH_FIRE,
    ARCH_FURNACE,
    ARCH_RECYCLER,
    ARCH_PLANTER,
    ARCH_CATCHER,
];
/// Bits the packed roles take on the wire.
pub const PACKED_ROLE_BITS: u32 = 3 * ROLE_ARCHES.len() as u32;
const _: () = assert!(PACKED_ROLE_BITS <= u16::BITS);

/// One archetype's three bits out of a packed set (`ItemRow::oven`), or 0
/// for an archetype that is not a converter.
pub fn unpack_roles(packed: u16, arch: u8) -> u8 {
    ROLE_ARCHES
        .iter()
        .position(|&a| a == arch)
        .map_or(0, |k| ((packed >> (3 * k)) & 7) as u8)
}

/// Which slots of a converter's box are for what: `fuel` slots from slot 0,
/// then `input`, then `output` — Rust's `BaseOven` `fuelSlots`,
/// `inputSlots` and `outputSlots`, numbered in their order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OvenLayout {
    pub fuel: u8,
    pub input: u8,
    pub output: u8,
}

impl OvenLayout {
    pub const fn fuel_slots(self) -> Range<usize> {
        0..self.fuel as usize
    }

    pub const fn input_slots(self) -> Range<usize> {
        self.fuel as usize..self.fuel as usize + self.input as usize
    }

    pub const fn output_slots(self) -> Range<usize> {
        self.fuel as usize + self.input as usize..self.slots()
    }

    /// Slots the layout uses. The box behind it is `STATION_SLOTS` wide; the
    /// slots past this take nothing.
    pub const fn slots(self) -> usize {
        self.fuel as usize + self.input as usize + self.output as usize
    }
}

/// Rust's camp fire: one log in the fire, one thing on the grill, and two
/// slots for what comes off it (the cooked food and the charcoal).
pub const FIRE_LAYOUT: OvenLayout = OvenLayout {
    fuel: 1,
    input: 1,
    output: 2,
};

const _: () = assert!(FIRE_LAYOUT.slots() <= STATION_SLOTS);

/// A planter box (farming v2): one water slot and nothing else. Its six
/// beds hold plants in `farm.rs`, not stacks; a waterskin of fresh water in
/// slot 0 is poured into the tank (`OvenState::water`) once a plant thirsts
/// and left there empty ([`crate::farm::FarmContent::water_vessel`]).
pub const PLANTER_LAYOUT: OvenLayout = OvenLayout {
    fuel: 1,
    input: 0,
    output: 0,
};

const _: () = assert!(PLANTER_LAYOUT.slots() <= STATION_SLOTS);

/// A water catcher (farming v2): one skin slot. An empty waterskin there is
/// filled from the barrel once it holds a skin's worth
/// ([`crate::farm::FarmContent::skin_wu`]), exactly what pouring one pays.
pub const CATCHER_LAYOUT: OvenLayout = OvenLayout {
    fuel: 1,
    input: 0,
    output: 0,
};

const _: () = assert!(CATCHER_LAYOUT.slots() <= STATION_SLOTS);

/// The sections of an archetype's slots, or `None` for a converter that has
/// none yet: every slot of it takes whatever it accepts, fuel burns from any
/// of them and what it makes lands in any.
pub fn layout(arch: u8) -> Option<OvenLayout> {
    match arch {
        ARCH_FIRE => Some(FIRE_LAYOUT),
        ARCH_PLANTER => Some(PLANTER_LAYOUT),
        ARCH_CATCHER => Some(CATCHER_LAYOUT),
        _ => None,
    }
}

/// The slots fuel is taken from, those that cook, and those a conversion
/// pays into. The whole box for an archetype with no [`layout`].
pub fn fuel_slots(arch: u8) -> Range<usize> {
    layout(arch).map_or(0..box_slots(arch), OvenLayout::fuel_slots)
}

pub fn input_slots(arch: u8) -> Range<usize> {
    layout(arch).map_or(0..box_slots(arch), OvenLayout::input_slots)
}

pub fn output_slots(arch: u8) -> Range<usize> {
    layout(arch).map_or(0..box_slots(arch), OvenLayout::output_slots)
}

/// May an item with these `roles` ([`CookContent::roles`]) sit in `slot` of
/// a converter of `arch`: the fuel slot takes fuel, the input what it
/// cooks, the output what it makes, and a slot past the layout nothing.
/// Asked of a role set rather than of content so the client, which holds
/// the roles off the item catalog, asks exactly the sim's question.
pub fn slot_takes(arch: u8, slot: usize, roles: u8) -> bool {
    let Some(l) = layout(arch) else {
        return roles != 0 && slot < box_slots(arch);
    };
    let want = if l.fuel_slots().contains(&slot) {
        ROLE_FUEL
    } else if l.input_slots().contains(&slot) {
        ROLE_INPUT
    } else if l.output_slots().contains(&slot) {
        ROLE_OUTPUT
    } else {
        0
    };
    roles & want != 0
}

/// Ticks between one oven's steps. Every oven steps on the tick where its
/// index and the tick agree mod this, so the store is walked in
/// `OVEN_PERIOD_TICKS` slices and no tick visits more than
/// `ceil(MAX_BOXES / OVEN_PERIOD_TICKS)` of them — bounded work (wall 4)
/// without a cursor to persist, and every oven still advances at one real
/// rate. Timers below therefore move in whole periods, never in ticks.
///
/// Bounded-work constant, not a knob: it is the sweep's shape and no
/// content value depends on it (a cook row states seconds, and the step
/// adds a period to a tick counter).
pub const OVEN_PERIOD_TICKS: u64 = 15;

/// One baked cook row: what goes in, what comes out, how long, and which
/// oven does it. `ticks == 0` ⇒ inert (the empty-table row).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CookRow {
    pub input: u16,
    pub output: u16,
    /// Units of `output` one conversion pays. One for every cooking row —
    /// a fire turns one steak into one steak — and the reason the field
    /// exists is the recycler, where a component is worth eight fragments
    /// and the ladder would otherwise be eight rows deep. The bake refuses
    /// zero, so a live row always pays.
    pub count: u16,
    /// Ticks one unit takes (content seconds × TICK_HZ; the bake keeps
    /// this ≥ 1, so nothing converts on the step it starts).
    ///
    /// Every row sharing this row's `(arch, input)` carries the same value
    /// — `validate::structural` refuses a set that disagrees — because the
    /// timer lives on the container's slot and one slot cannot hold two
    /// clocks.
    pub ticks: u32,
    /// `ARCH_FIRE`, `ARCH_FURNACE` or `ARCH_RECYCLER` — which container
    /// runs the row.
    pub arch: u8,
}

impl CookRow {
    pub const INERT: Self = Self {
        input: 0,
        output: 0,
        count: 0,
        ticks: 0,
        arch: ARCH_FIRE,
    };
}

/// The whole oven ruleset the sim knows, baked from
/// `content/cooking.toml`. Construction input like the gather table: the
/// boot path installs it before the first tick and the WAL pins the
/// content hash it came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CookContent {
    /// What burns. `fuel_ticks == 0` ⇒ nothing burns, so nothing lights.
    pub fuel_item: u16,
    pub fuel_ticks: u32,
    /// What a burned unit leaves behind, and how much of one per unit in
    /// hundredths. `byproduct_pct == 0` ⇒ fuel leaves nothing.
    pub byproduct: u16,
    pub byproduct_pct: u16,
    /// What the small generator burns (`power.rs`, `deployables.toml`
    /// `[power]`), and how long a unit runs it. `gen_fuel_ticks == 0` ⇒ it
    /// never starts. It leaves nothing behind.
    pub gen_fuel_item: u16,
    pub gen_fuel_ticks: u32,
    pub rows: [CookRow; MAX_COOK_ROWS],
    pub row_count: u16,
    /// The farm (`farm.rs`, `cooking.toml` `[farm]` and `[[crop]]`): inline
    /// here so `SimTables` and its installers stay as they are.
    pub farm: crate::farm::FarmContent,
}

impl CookContent {
    /// Inert: nothing burns, nothing cooks, every light refuses.
    /// `World::new` starts here.
    pub const EMPTY: Self = Self {
        fuel_item: 0,
        fuel_ticks: 0,
        byproduct: 0,
        byproduct_pct: 0,
        gen_fuel_item: 0,
        gen_fuel_ticks: 0,
        rows: [CookRow::INERT; MAX_COOK_ROWS],
        row_count: 0,
        farm: crate::farm::FarmContent::EMPTY,
    };

    /// Synthetic table for the parity/replay/alloc gates, over the gather
    /// probe fixture's 8 items (fixture, not game content). Item 0 burns,
    /// leaves item 5 at half a unit each, and item 1 cooks into item 6 on
    /// a fire — so both halves of the sweep run inside the gates even
    /// while the shipped content has no cook row.
    pub fn probe_fixture() -> Self {
        let mut c = Self::EMPTY;
        c.fuel_item = 0;
        c.fuel_ticks = 30;
        c.byproduct = 5;
        c.byproduct_pct = 50;
        c.row_count = 3;
        c.rows[0] = CookRow {
            input: 1,
            output: 6,
            count: 1,
            ticks: 60,
            arch: ARCH_FIRE,
        };
        // The recycler's half (recycler v0), and it is deliberately TWO
        // rows over one input: item 2 pays item 6 twice and item 7 once on
        // a single 30-tick timer, which is the multi-row conversion path —
        // every row over an input firing together, applied to a scratch
        // copy and committed whole. One row would exercise nothing the
        // fire above does not.
        //
        // The probe script places a recycler (deploy row 6) and switches
        // it on, so the archetype's own branch — the burn that is skipped,
        // and the match that must not refuse for want of fuel — runs
        // inside parity, replay and alloc. What it does NOT drive is a
        // conversion, because no command in the probe puts an item inside
        // a container; the fire has had that gap since oven v0 and
        // `tests/oven.rs` is where both are actually gated.
        c.rows[1] = CookRow {
            input: 2,
            output: 6,
            count: 2,
            ticks: 30,
            arch: ARCH_RECYCLER,
        };
        c.rows[2] = CookRow {
            input: 2,
            output: 7,
            count: 1,
            ticks: 30,
            arch: ARCH_RECYCLER,
        };
        c
    }

    /// The row that carries the CLOCK for `item` at this archetype — the
    /// first of what may be several. Every row over one `(arch, input)`
    /// shares a `ticks` (the bake refuses a set that does not), so "the
    /// first" and "all of them" agree about when the conversion lands, and
    /// only the pay differs.
    pub fn row_for(&self, arch: u8, item: u16) -> Option<&CookRow> {
        self.rows[..self.row_count as usize]
            .iter()
            .find(|r| r.ticks > 0 && r.arch == arch && r.input == item)
    }

    /// Every live row over one `(arch, input)` — what a finished
    /// conversion pays, in table order.
    pub fn rows_for(&self, arch: u8, item: u16) -> impl Iterator<Item = &CookRow> {
        self.rows[..self.row_count as usize]
            .iter()
            .filter(move |r| r.ticks > 0 && r.arch == arch && r.input == item)
    }

    /// What `item` is to a converter of this archetype ([`ROLE_FUEL`],
    /// [`ROLE_INPUT`], [`ROLE_OUTPUT`]); 0 is nothing it has a use for.
    ///
    /// The fuel and byproduct clauses are asked of BURNERS only. A
    /// recycler that inherited them would accept wood it can never spend
    /// and charcoal it can never make — a second wood chest wearing an
    /// oven's rule, which is the exact thing that rule exists to prevent.
    pub fn roles(&self, arch: u8, item: u16) -> u8 {
        let burns = OvenState::arch_burns(arch);
        let mut roles = 0;
        let (fuel, fuel_ticks) = self.fuel_of(arch);
        if burns && fuel_ticks > 0 && item == fuel {
            roles |= ROLE_FUEL;
        }
        let farm = &self.farm;
        let waters = arch == ARCH_PLANTER && farm.skin_wu > 0;
        if waters && item == farm.water_vessel {
            roles |= ROLE_FUEL;
        }
        // A catcher's one slot takes a skin, to be filled and taken back.
        if arch == ARCH_CATCHER && farm.skin_wu > 0 && item == farm.water_vessel {
            roles |= ROLE_FUEL;
        }
        if self.row_for(arch, item).is_some() {
            roles |= ROLE_INPUT;
        }
        // A seed is a planter's input as a client hint only: the planter has
        // no input slots, so the move verb still refuses it, and the client
        // reads this off the catalog to offer planting.
        if arch == ARCH_PLANTER && farm.crop_of_item(item).is_some() {
            roles |= ROLE_INPUT;
        }
        // What the container itself made stays where it landed: an output
        // that could not be moved back out through its own door would be
        // trapped by the rule meant to keep junk out.
        if (burns && arch != ARCH_GENERATOR && self.byproduct_pct > 0 && item == self.byproduct)
            || (waters && item == farm.water_vessel)
            || self.rows[..self.row_count as usize]
                .iter()
                .any(|r| r.ticks > 0 && r.arch == arch && r.output == item)
        {
            roles |= ROLE_OUTPUT;
        }
        roles
    }

    /// What a burner of this archetype burns and how long a unit lasts: the
    /// generator's low grade fuel, every other burner's wood.
    pub fn fuel_of(&self, arch: u8) -> (u16, u32) {
        if arch == ARCH_GENERATOR {
            (self.gen_fuel_item, self.gen_fuel_ticks)
        } else {
            (self.fuel_item, self.fuel_ticks)
        }
    }

    /// May `item` go into a container of this archetype at all.
    pub fn accepts(&self, arch: u8, item: u16) -> bool {
        self.roles(arch, item) != 0
    }

    /// May `item` go into `slot` of a container of this archetype — the
    /// move verb's whole question (`inventory::REFUSE_M_OVEN`).
    pub fn accepts_at(&self, arch: u8, slot: usize, item: u16) -> bool {
        slot_takes(arch, slot, self.roles(arch, item))
    }

    /// `item`'s roles at every converter, three bits each in
    /// [`ROLE_ARCHES`] order: the item catalog's `oven` column, which is how
    /// a client that links no content knows where a stack goes.
    pub fn packed_roles(&self, item: u16) -> u16 {
        ROLE_ARCHES.iter().enumerate().fold(0, |acc, (k, &arch)| {
            acc | (u16::from(self.roles(arch, item)) << (3 * k))
        })
    }
}

/// One oven's own state, index-aligned to `Deploys::boxes()`. Every
/// container carries one; `arch` is what says whether it is an oven at
/// all, and it is the placed deployable's archetype rather than a bool so
/// the cook rows can be selected without a second lookup into the deploy
/// store on every step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OvenState {
    /// The owning deployable's archetype (`deploy::ARCH_*`). A storage
    /// box carries `ARCH_BOX` here and `is_oven` is false for it.
    pub arch: u8,
    pub lit: bool,
    /// Ticks left on the fuel unit currently burning. Zero with `lit` set
    /// means the next step must consume a unit or snuff the oven.
    pub burn: u16,
    /// Byproduct accumulator in hundredths of a unit.
    pub bank: u16,
    /// Per-slot cook progress in ticks. Frozen, not reset, while the oven
    /// is out: a fire you relight finishes what it started, which is the
    /// kinder reading and the one that cannot lose a player's food to a
    /// misclick.
    pub cook: [u16; BOX_SLOTS],
    /// A planter's or a catcher's water tank, in water units (`farm.rs`:
    /// 1 wu is one plant drinking for one tick). Zero for everything else.
    pub water: u32,
}

impl OvenState {
    /// Does this archetype spend fuel to run? Fire and furnace do; the
    /// recycler does not, and a storage box is not a converter at all.
    ///
    /// An associated fn rather than a method because `CookContent::accepts`
    /// asks it of a bare archetype — the move verb knows what it is moving
    /// into before it has a state row in hand.
    pub fn arch_burns(arch: u8) -> bool {
        arch == ARCH_FIRE || arch == ARCH_FURNACE || arch == ARCH_GENERATOR
    }

    /// Does this burner warm whoever is near while lit (comfort, the cold)?
    /// A fire and a furnace; a generator burns its fuel in an engine.
    pub fn arch_heats(arch: u8) -> bool {
        arch == ARCH_FIRE || arch == ARCH_FURNACE
    }

    /// Does this container convert at all — the sweep's filter and
    /// `oven_index`'s. A recycler answers yes and burns nothing.
    pub fn arch_converts(arch: u8) -> bool {
        Self::arch_burns(arch)
            || arch == ARCH_RECYCLER
            || arch == ARCH_PLANTER
            || arch == ARCH_CATCHER
    }

    /// Does this converter run without a switch? A planter is always
    /// growing and a catcher always catching: there is nothing to light
    /// and nothing to snuff.
    pub fn arch_always_on(arch: u8) -> bool {
        arch == ARCH_PLANTER || arch == ARCH_CATCHER
    }

    /// Does this container keep a water tank ([`Self::water`])? A planter
    /// and a catcher do; the save and the state hash carry it only there.
    pub fn arch_has_tank(arch: u8) -> bool {
        arch == ARCH_PLANTER || arch == ARCH_CATCHER
    }

    pub fn burns(&self) -> bool {
        Self::arch_burns(self.arch)
    }

    pub fn is_converter(&self) -> bool {
        Self::arch_converts(self.arch)
    }
}

/// Add `amount` of `item` to a container's slots: top up matching stacks
/// in slot order, then fill empties. Returns what fit.
///
/// `gather::inv_add`'s shape against a slice, because an oven's slots are
/// `BOX_SLOTS` wide and that function is typed to `INV_SLOTS`. Callers
/// here refuse to run a conversion that would not fit whole, so the
/// take-what-fits return is checked and never a silent loss.
fn slots_add(slots: &mut [ItemStack], item: u16, amount: u16, stack_max: u16, cond: u16) -> u16 {
    if stack_max == 0 {
        return 0;
    }
    let mut left = amount;
    for s in slots.iter_mut() {
        if left == 0 {
            break;
        }
        if s.count > 0 && s.item == item && s.cond == cond && s.count < stack_max {
            let room = stack_max - s.count;
            let put = room.min(left);
            s.count += put;
            left -= put;
        }
    }
    for s in slots.iter_mut() {
        if left == 0 {
            break;
        }
        if s.count == 0 {
            let put = stack_max.min(left);
            *s = ItemStack {
                item,
                count: put,
                cond,
                skin: 0,
                ..ItemStack::EMPTY
            };
            left -= put;
        }
    }
    amount - left
}

/// Would `amount` of `item` fit whole? The question `slots_add` cannot be
/// asked after the fact, and every conversion below asks it first.
fn slots_room(slots: &[ItemStack], item: u16, amount: u16, stack_max: u16, cond: u16) -> bool {
    if stack_max == 0 {
        return false;
    }
    let mut room = 0u32;
    for s in slots.iter() {
        if s.count == 0 {
            room += stack_max as u32;
        } else if s.item == item && s.cond == cond && s.count < stack_max {
            room += (stack_max - s.count) as u32;
        }
        if room >= amount as u32 {
            return true;
        }
    }
    false
}

/// Announce an oven's state. `by` is the hand that pressed, or 0 when the
/// oven snuffed itself — the same posture `EV_SLOT_RESPAWNED` takes for a
/// fact with no actor behind it.
///
/// `pub(crate)` because the research table announces with it too
/// (research table v1): a running research is "lit" on the wire, so the
/// client's lit set and the one event it already decodes carry the table's
/// state with nothing new to learn.
pub(crate) fn announce(
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    lit: bool,
    by: u32,
    events: &mut EventQueue,
) {
    events.push(
        EV_OVEN,
        crate::gather::cell_key(cx, cz),
        ((level as u32) << 16) | ((loc as u32) << 8) | lit as u32,
        by,
    );
}

/// Integer refusal reason for a use press on an oven with nothing to
/// burn. Lives in `deploy.rs`'s `REFUSE_D_*` numbering because it rides
/// `EV_DEPLOY_REFUSED` with the rest of the deployable verbs' refusals.
pub use crate::deploy::REFUSE_D_FUEL;

/// Apply one use press against the oven at the address: light it, or
/// snuff it. Reach is the box's own — `BUILD_REACH_M` planar, then `reach`,
/// the world's hand test (`reach.rs`: same storey, nothing built in the way)
/// — so the press that opens a fire is the press that can light it.
///
/// Returns false when no oven stands there — `world.rs` then routes the
/// press to the door verb, which owns the same command.
#[allow(clippy::too_many_arguments)]
pub fn toggle(
    cc: &CookContent,
    deploys: &mut Deploys,
    p: &crate::world::Player,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    events: &mut EventQueue,
    reach: impl Fn(&Deploys, usize) -> bool,
) -> bool {
    let Some(i) = deploys.oven_index(crate::deploy::box_key(cx, cz, level, loc)) else {
        return false;
    };
    if !deploys.box_in_reach(i, p) || !reach(deploys, i) {
        events.push(
            crate::world::EV_DEPLOY_REFUSED,
            p.id,
            crate::deploy::REFUSE_D_REACH,
            0,
        );
        return true;
    }
    let (boxes, ovens) = deploys.oven_parts_mut();
    let st = &mut ovens[i];
    // A planter has no switch: it is always growing.
    if OvenState::arch_always_on(st.arch) {
        return true;
    }
    if st.lit {
        st.lit = false;
        announce(cx, cz, level, loc, false, p.id, events);
        return true;
    }
    // Fuel already inside is the whole condition: a match lights what is
    // laid, it does not lay it. Asked of BURNERS only — a recycler has no
    // fuel to lay, so the switch is just a switch, and refusing it for
    // want of something it never consumes would be a rule with no reason
    // behind it.
    let (fuel, fuel_ticks) = cc.fuel_of(st.arch);
    let has_fuel = !st.burns()
        || st.burn > 0
        || (fuel_ticks > 0
            && boxes[i].items[fuel_slots(st.arch)]
                .iter()
                .any(|s| s.count > 0 && s.item == fuel));
    if !has_fuel {
        events.push(crate::world::EV_DEPLOY_REFUSED, p.id, REFUSE_D_FUEL, 0);
        return true;
    }
    st.lit = true;
    announce(cx, cz, level, loc, true, p.id, events);
    true
}

/// Step every oven whose turn this tick is (`OVEN_PERIOD_TICKS`).
///
/// One step is, in order: spend the period off the burning unit; take a
/// fresh unit (and bank its byproduct) when the last one is gone, or
/// snuff the oven when there is none; then advance every slot holding a
/// cookable input and convert the ones that finished. The order matters
/// and is the reference's: an oven that runs dry this step does not also
/// cook this step.
///
/// A planter is skipped: its plants grow on `farm::step`, right after.
pub fn sweep(
    cc: &CookContent,
    gather: &GatherContent,
    deploys: &mut Deploys,
    tick: u64,
    smelt_pct: u32,
    events: &mut EventQueue,
) {
    let period = OVEN_PERIOD_TICKS;
    let phase = tick % period;
    let (boxes, ovens) = deploys.oven_parts_mut();
    for i in (phase as usize..ovens.len()).step_by(period as usize) {
        if !ovens[i].is_converter() || !(ovens[i].lit || OvenState::arch_always_on(ovens[i].arch)) {
            continue;
        }
        let arch = ovens[i].arch;
        // The farm's tanks run in `farm::step`.
        if arch == ARCH_PLANTER || arch == ARCH_CATCHER {
            continue;
        }
        let step = period as u16;
        // The fire's sections (`layout`); the whole box for the rest.
        let (fuel, input, out) = (fuel_slots(arch), input_slots(arch), output_slots(arch));

        // 1. Fuel. The unit burning now, then the next one. Burners only:
        //    a recycler runs on nothing and can never snuff itself, which
        //    is why its switch is the only thing that turns it off.
        if ovens[i].burns() {
            ovens[i].burn = ovens[i].burn.saturating_sub(step);
            if ovens[i].burn == 0 {
                let (fuel_item, fuel_ticks) = cc.fuel_of(arch);
                let taken = if fuel_ticks == 0 {
                    false
                } else {
                    take_one(&mut boxes[i].items[fuel.clone()], fuel_item)
                };
                if !taken {
                    ovens[i].lit = false;
                    let b = boxes[i];
                    announce(b.cx, b.cz, b.level, b.loc, false, 0, events);
                    continue;
                }
                ovens[i].burn = fuel_ticks.min(u16::MAX as u32) as u16;
                // The byproduct, banked in hundredths and paid whole. An
                // engine leaves none.
                if arch == ARCH_GENERATOR {
                    continue;
                }
                ovens[i].bank = ovens[i].bank.saturating_add(cc.byproduct_pct);
                let units = ovens[i].bank / 100;
                if units > 0 {
                    let cap = gather.stack_max_of(cc.byproduct);
                    let cond = gather.cond_max_of(cc.byproduct);
                    if slots_room(&boxes[i].items[out.clone()], cc.byproduct, units, cap, cond) {
                        slots_add(
                            &mut boxes[i].items[out.clone()],
                            cc.byproduct,
                            units,
                            cap,
                            cond,
                        );
                        ovens[i].bank -= units * 100;
                    }
                    // No room: the bank keeps counting. Nothing is destroyed
                    // and nothing is paid twice — the next step that finds
                    // room pays the whole debt (bounded by the accumulator's
                    // own saturating add).
                }
            }
        }

        // 2. Convert. Every input slot at once — the fire's one grill slot,
        //    a recycler's whole hopper. Nothing else cooks: what came off
        //    the grill sits in the output and stays as it came off.
        for s in 0..box_slots(arch) {
            if !input.contains(&s) {
                ovens[i].cook[s] = 0;
                continue;
            }
            let stack = boxes[i].items[s];
            let Some(row) = cc.row_for(arch, stack.item).copied() else {
                ovens[i].cook[s] = 0;
                continue;
            };
            if stack.count == 0 {
                ovens[i].cook[s] = 0;
                continue;
            }
            // A row that pays its own input back boils it (the water pass):
            // a vessel of sea water on the fire comes off fresh, in place,
            // and anything else on that row — fresh, empty — does not cook.
            let boils = row.output == stack.item;
            let mut sea = crate::survival::Water::of(stack.data);
            if boils && !sea.salt {
                ovens[i].cook[s] = 0;
                continue;
            }
            // A furnace cooks faster while a work's ceiling turns the smelt
            // knob (`works::KNOB_SMELT_PCT`); everything else at its own pace.
            let cook_step = if arch == crate::deploy::ARCH_FURNACE {
                (step as u32 * smelt_pct / 100).min(u16::MAX as u32) as u16
            } else {
                step
            };
            ovens[i].cook[s] = ovens[i].cook[s].saturating_add(cook_step);
            if (ovens[i].cook[s] as u32) < row.ticks {
                continue;
            }
            if boils {
                sea.salt = false;
                boxes[i].items[s].data = sea.data();
                ovens[i].cook[s] = 0;
                continue;
            }
            // Pay every row over this input, on a scratch copy, and commit
            // only if the WHOLE conversion fit. One output could be
            // checked in place (`slots_room`) and several cannot: the
            // first payment changes the room left for the second, so a
            // per-row check would pass a set that does not fit and leave a
            // half-converted container behind. Half-applied is a dupe or a
            // loss depending on which half you count (`inventory.rs`), so
            // the unit of work is the whole row set or none of it.
            //
            // `BOX_SLOTS` stacks on the stack, copied twice — no
            // allocation in the tick (wall 2), and `test_alloc_zero` drives
            // this branch through the probe fixture's fire.
            let mut scratch = boxes[i].items;
            scratch[s].count -= 1;
            if scratch[s].count == 0 {
                scratch[s] = ItemStack::default();
            }
            let mut fits = true;
            // The town's public recyclers pay less than your own: safety has
            // a price (Rust's safe-zone recyclers pay 40% against 60%).
            let public = arch == crate::deploy::ARCH_RECYCLER
                && boxes[i].owner == crate::deploy::WORLD_OWNER;
            for r in cc.rows_for(arch, stack.item) {
                let mut r = *r;
                if public {
                    r.count = (r.count as u32 * crate::town::PUBLIC_RECYCLE_PCT / 100) as _;
                    if r.count == 0 {
                        continue;
                    }
                }
                let cap = gather.stack_max_of(r.output);
                // A converter's output is a mint, so it arrives at its own
                // ceiling — inert for every shipped row (nothing an oven
                // pays carries condition), and the day a recycler pays a
                // tool back this is what keeps it from arriving dead.
                if slots_add(
                    &mut scratch[out.clone()],
                    r.output,
                    r.count,
                    cap,
                    gather.cond_max_of(r.output),
                ) < r.count
                {
                    fits = false;
                    break;
                }
            }
            if !fits {
                // Full. Hold the finished unit on the fire rather than
                // burning it away: progress stays at the line, and the
                // step after a slot frees pays it out.
                ovens[i].cook[s] = row.ticks.min(u16::MAX as u32) as u16;
                continue;
            }
            boxes[i].items = scratch;
            ovens[i].cook[s] = 0;
        }
    }
}

/// Take one unit of `item` out of a container's slots, in slot order.
/// Returns whether a unit was found.
fn take_one(slots: &mut [ItemStack], item: u16) -> bool {
    for s in slots.iter_mut() {
        if s.count > 0 && s.item == item {
            s.count -= 1;
            if s.count == 0 {
                *s = ItemStack::default();
            }
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stacks(n: usize) -> Vec<ItemStack> {
        vec![ItemStack::default(); n]
    }

    #[test]
    fn slots_add_tops_up_then_fills() {
        let mut s = stacks(3);
        s[0] = ItemStack {
            item: 1,
            count: 8,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        assert_eq!(slots_add(&mut s, 1, 5, 10, 0), 5);
        assert_eq!(
            s[0],
            ItemStack {
                item: 1,
                count: 10,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            }
        );
        assert_eq!(
            s[1],
            ItemStack {
                item: 1,
                count: 3,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            }
        );
    }

    #[test]
    fn slots_room_agrees_with_what_add_takes() {
        let mut s = stacks(2);
        s[0] = ItemStack {
            item: 1,
            count: 9,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        s[1] = ItemStack {
            item: 2,
            count: 4,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        assert!(slots_room(&s, 1, 1, 10, 0));
        assert!(!slots_room(&s, 1, 2, 10, 0));
        assert_eq!(slots_add(&mut s, 1, 2, 10, 0), 1);
    }

    /// A stack cap of zero is an item the content never declared, and
    /// nothing may be paid into a container for it.
    #[test]
    fn a_zero_cap_holds_nothing() {
        let mut s = stacks(2);
        assert!(!slots_room(&s, 1, 1, 0, 0));
        assert_eq!(slots_add(&mut s, 1, 1, 0, 0), 0);
    }

    #[test]
    fn take_one_empties_the_slot_canonically() {
        let mut s = stacks(2);
        s[1] = ItemStack {
            item: 3,
            count: 1,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        assert!(take_one(&mut s, 3));
        assert_eq!(s[1], ItemStack::default());
        assert!(!take_one(&mut s, 3));
    }

    /// The fixture's two halves: item 0 burns, item 1 cooks, and nothing
    /// else may be put in a fire.
    #[test]
    fn the_fixture_accepts_only_its_own_items() {
        let cc = CookContent::probe_fixture();
        assert!(cc.accepts(ARCH_FIRE, 0), "fuel");
        assert!(cc.accepts(ARCH_FIRE, 1), "input");
        assert!(cc.accepts(ARCH_FIRE, 5), "byproduct comes back out");
        assert!(cc.accepts(ARCH_FIRE, 6), "output comes back out");
        assert!(!cc.accepts(ARCH_FIRE, 2), "everything else");
        assert!(
            !cc.accepts(ARCH_FURNACE, 1),
            "a fire row is not a furnace row"
        );
        assert!(cc.accepts(ARCH_FURNACE, 0), "fuel burns in both");
    }

    /// The catalog's roles column unpacks, per archetype, to exactly the
    /// roles the move verb asks of — the client routes a stack on it.
    #[test]
    fn packed_roles_unpack_to_the_move_verbs_roles() {
        let cc = CookContent::probe_fixture();
        for item in 0..8 {
            let packed = cc.packed_roles(item);
            assert!(u32::from(packed) < 1 << PACKED_ROLE_BITS);
            for arch in ROLE_ARCHES {
                assert_eq!(unpack_roles(packed, arch), cc.roles(arch, item));
            }
        }
        assert_eq!(cc.roles(ARCH_FIRE, 0), ROLE_FUEL);
        assert_eq!(cc.roles(ARCH_FIRE, 1), ROLE_INPUT);
        assert_eq!(cc.roles(ARCH_FIRE, 6), ROLE_OUTPUT);
        assert_eq!(cc.roles(ARCH_RECYCLER, 2), ROLE_INPUT);
        assert_eq!(unpack_roles(u16::MAX, crate::deploy::ARCH_BOX), 0);
        // The fire's sections, and nothing past them.
        assert!(slot_takes(ARCH_FIRE, 0, ROLE_FUEL) && !slot_takes(ARCH_FIRE, 1, ROLE_FUEL));
        assert!(slot_takes(ARCH_FIRE, 3, ROLE_OUTPUT) && !slot_takes(ARCH_FIRE, 4, ROLE_OUTPUT));
        // An unsectioned converter takes what it accepts anywhere.
        assert!(slot_takes(ARCH_RECYCLER, 11, ROLE_INPUT));
    }

    /// The inert table lights nothing: `fuel_ticks == 0` is the whole
    /// guard, and it is what `World::new` starts holding.
    #[test]
    fn the_empty_table_accepts_nothing() {
        let cc = CookContent::EMPTY;
        assert!(!cc.accepts(ARCH_FIRE, 0));
        assert!(cc.row_for(ARCH_FIRE, 0).is_none());
    }
}
