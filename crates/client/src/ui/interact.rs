//! What the player is aiming at, and what `E` therefore does.
//!
//! A port of `web/src/interact.js`'s `resolveInteract`/`promptFor`, kept pure
//! and in `ui/` for this module tree's stated reason: a pick is arithmetic,
//! and arithmetic inside a Bevy system is arithmetic no headless test can
//! call. `crates/client/tests/ui.rs` drives it in the **code** tier.
//!
//! ## Two ranks, and the first always beats the second
//!
//! - **aimed** — the candidate is in FRONT of the player (its projection on
//!   the look direction is positive) and lies within [`AIM_RADIUS_M`] of the
//!   aim line. Among these the nearest wins, which is what a raycast would
//!   answer: a hearth a metre in front of a box is the thing *between* you
//!   and the box, not a worse version of it.
//! - **nearby** — everything else in reach; nearest wins.
//!
//! Nothing is ever excluded for being off-aim. Being off-aim only means
//! losing to something that is not. Standing between a hearth and a box, look
//! at the box and the box wins however much closer the hearth is; turn round
//! and it reverses.
//!
//! **The `t > 0` half of the aimed test is load-bearing**, and the browser
//! learned it by probing rather than by reasoning: without it a hearth whose
//! cell centre is exactly under the player's feet sits at distance zero from
//! the aim line and trumps every box in the room.
//!
//! ## Reach is not a client knob
//!
//! [`REACH_M`] is `sim_core::deploy::STATION_REACH_M` by import, because
//! the sim gates a box, a furnace or a bench open (`deploy.rs`) on exactly
//! that number; a door and a bag are `backpack::LOOT_REACH_M`, measured to
//! the thing itself (a hearth feed allows more).
//! Picking a target outside it costs a round trip and a refusal — the
//! quantize-both-sides law (`CLAUDE.md`) applied to reach.

use protocol::event::{ItemCatalog, WireBag};
use sim_core::backpack::LOOT_REACH_M;
use sim_core::deploy::{
    box_key, BagAnchor, DeployContent, DeployRec, ARCH_BAG, ARCH_BOX, ARCH_DOOR, ARCH_DOUBLE_DOOR,
    ARCH_FIRE, ARCH_FURNACE, ARCH_GARAGE_DOOR, ARCH_HEARTH, ARCH_RECYCLER, ARCH_RESEARCH,
    ARCH_WORKBENCH, ARCH_WORKBENCH2, ARCH_WORKBENCH3,
};
use sim_core::footprint::Rect;
use sim_core::movement::POS_XZ_Q;

pub use sim_core::deploy::STATION_REACH_M as REACH_M;

/// How far off the aim line a thing may sit and still count as aimed at.
///
/// PROPOSED — `DECISIONS.md` §open ("interact aim radius v0"), carried over
/// from the browser resolver, which is the one number this pick needed that
/// no doc and no Rust constant already fixed. 1.0 m is the deployable's own
/// scale: a box and a hearth are roughly a metre across in a 3 m build cell,
/// so a crosshair within a metre of the centre is a crosshair on the thing.
pub const AIM_RADIUS_M: f32 = 1.0;

/// What `E` would do. `None` never carries a prompt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Verb {
    #[default]
    None,
    Door,
    Bag,
    Box,
    Hearth,
    /// A fire or a furnace — one verb for both, because they are one
    /// thing in the sim (`sim-core/oven.rs`) and the prompt names a KIND.
    Fire,
    /// A recycler. The same sim class as the two above and deliberately
    /// **not** the same verb: the prompt names a KIND, and "FIRE" over a
    /// machine that burns nothing would teach the wrong noun for the
    /// second key. What it shares with `Fire` is the shape of the
    /// interaction — a container with a switch — and that shows up as the
    /// two arms agreeing everywhere the code asks a question about
    /// containers, never as one variant doing both jobs.
    Recycler,
    /// A planter box (crops v0): a container that grows. `E` opens it.
    Planter,
    /// A water catcher (farming v2): a barrel with one skin slot. `E` opens
    /// it, the planter's panel, to leave an empty skin or take a full one.
    Catcher,
    /// A player's vending machine (`sim_core::shop`): `E` opens its shop
    /// panel, the offers and Buy for anyone, the slots and the offer editor
    /// for its owner's crew. `handle` is its box key.
    Shop,
    /// A research table (research v0). The one verb here that acts on what
    /// is in your HAND rather than on what is at the address — the table
    /// holds nothing — so the prompt names the held item and `E` spends it.
    Research,
    /// An authored world container — the haven pad's crate, a waystation's
    /// cache (`sim-core/worldcont.rs`).
    ///
    /// **The one verb on this enum that is not a deployable.** Every other
    /// variant is born from an `ARCH_*` on a record the deploy sync sent;
    /// this one is born from a terrain `Occupant`, which terrain places as
    /// a pure function of the seed and no packet ever mentions. So it is
    /// resolved by the *second* resolver (`resolve_open`, beside
    /// `resolve_swing`) and folded into the pick by the caller — the
    /// deploy scan cannot see it, because there is nothing there to see.
    ///
    /// One variant for both kinds, `Fire`'s argument exactly: a crate and
    /// a cache are one thing in the sim, differing only in the loot table
    /// their occupant selects, and the prompt names a KIND. What the
    /// player is told apart is what is inside.
    Crate,
    /// A loose stack lying on the ground (`sim-core/grounditem.rs`) — what
    /// a smashed barrel left behind.
    ///
    /// **The second verb here that is not a deployable**, `Crate`'s
    /// company, and it is resolved by a third scan for the same reason:
    /// a loose stack is neither a record the deploy sync sent nor a
    /// terrain occupant, it is a set the server states outright
    /// (`ClientCore::ground_items`).
    ///
    /// Aimed like the rest ([`resolve_take_aimed`]): the stack the
    /// crosshair is on, else the nearest in reach. The take sends the
    /// pick's id (wire v109), so the key takes the stack the prompt names.
    Take,
    /// A workbench, any rung (tech tree v0). One verb for three
    /// archetypes, `Fire`'s argument again: the prompt names a KIND, and
    /// which level you are standing at is the sim's business — the tree
    /// panel `E` opens shows every node and the server refuses a rung
    /// you have not built. Before this verb a workbench was pure
    /// proximity token: the first deployable a player could place and
    /// not press.
    TechTree,
    Assist,
    /// A standing, awake player, with a syringe or a bandage in hand
    /// (`ClientCore::held_heal_slot`): `E` uses it on them
    /// (`ActionMsg::Treat`). `handle` is their id, `item` what is in hand.
    /// Aimed, by [`resolve_heal`]; a downed body stays `Assist`.
    Heal,
    /// A kiosk in the town (THE GATE, `sim_core::vend`): `handle` is the
    /// vendor index. Resolved by nearness like `Take`, from the town's own
    /// layout — there is no record on the wire to aim at.
    Trade,
    /// A card reader or an exit lever at the Black Ziggurat
    /// (`sim_core::monument`): `handle` is the door, `lit` true for the
    /// lever. Resolved by nearness, like `Trade`.
    Swipe,
    /// A berry bush or hemp, picked by hand (`sim_core::gather::pick`):
    /// `handle` is its cell key and `occupant` says which. Resolved by
    /// [`resolve_pick`], beside `Crate`'s [`resolve_open`], and folded into
    /// the pick the same way.
    Pick,
    /// A crop (farming v2): `plant` is its wire record. Resolved by
    /// [`resolve_plant`] against the plants' pick cylinders and folded in by
    /// [`fold_plant`]: it wins over the planter it stands in, which keeps
    /// the planter's address on the pick so `E` can still open it.
    Plant,
    /// A work's terminal (`sim_core::works`, `ARC.md` F1): `handle` is the
    /// work. Resolved by nearness from the work's own spot (`sim_core::spot`),
    /// like `Trade` — the terminal is a place you walk up to.
    Work,
    /// A speaker (`sim_core::lore`): `handle` is the speaker. By nearness.
    Talk,
    /// An inscription: `handle` is the stone. By nearness.
    Read,
    /// A mechanism's dial (`sim_core::mech`): `handle` is mechanism << 8 |
    /// dial, `item` the notch it shows. By nearness, at the sim's dial reach.
    Turn,
    /// A sleeping player (`Player::sleeping`): `E` opens their pack
    /// (`inventory::CONT_BODY`), as Rust lets you loot a sleeper where it
    /// lies. `handle` is their id. Aimed, by [`resolve_sleeper`].
    Sleeper,
    /// One of THE GATE's big wheel terminals (`sim_core::casino`): `handle`
    /// is the terminal. By nearness, like `Trade` ([`resolve_casino`]).
    Wheel,
    /// One of THE GATE's slot machines: `handle` is the machine. By
    /// nearness.
    Slots,
    /// A casino seat (`sim_core::seat`): `handle` is the seat, or
    /// `seat::SEAT_NONE` to stand up. By nearness ([`resolve_seat`]).
    Sit,
    /// An electric switch (`sim_core::power`): `E` flips it, which is the
    /// use verb at its address; `open` is its position. `handle` is its box
    /// key, so the wire tool can name it.
    Switch,
    /// Any other power part — a solar panel, a battery, a splitter, a root
    /// combiner, a ceiling light. Nothing on `E`; aimed so the wire tool can
    /// name it (`handle`, its box key) and the prompt can say what it is.
    Part,
    /// A sleeping bag of your own (`ARCH_BAG` at an address on
    /// `ClientCore::own_bags`, which [`Aim::own_bags`] lends): `E` gives it to
    /// a teammate, Rust's assign bag — the TEAM screen opens with a GIVE BAG
    /// button by each one (`ActionMsg::BagGive`). Somebody else's bag offers
    /// nothing: the wire does not say whose a bag is, and nothing is yours
    /// to do there.
    SleepingBag,
    /// The ziggurat's coffer (`sim_core::beacon`): `lit` while it may be
    /// forced. By nearness ([`resolve_coffer`]).
    Coffer,
}

/// A power part's name, by archetype, for its prompt and the wire tool's.
pub fn part_name(arch: u8) -> &'static str {
    use sim_core::deploy::*;
    match arch {
        ARCH_GENERATOR => "SMALL GENERATOR",
        ARCH_SOLAR => "SOLAR PANEL",
        ARCH_BATTERY => "BATTERY",
        ARCH_SWITCH => "SWITCH",
        ARCH_SPLITTER => "SPLITTER",
        ARCH_COMBINER => "ROOT COMBINER",
        ARCH_LIGHT => "CEILING LIGHT",
        ARCH_TURRET => "AUTO TURRET",
        _ => "PART",
    }
}

impl Verb {
    /// The tiebreak order, and the only place the browser chain's ordering
    /// survives.
    ///
    /// Two candidates can score exactly equal — two boxes placed symmetrically
    /// about the aim ray is the ordinary case, and the floats compare exactly
    /// because both sides came out of the same arithmetic. The pick still has
    /// to be a function of its inputs alone, or the prompt drawn on one frame
    /// and the verb run on the keypress could differ while the world stood
    /// still. So a dead tie falls back to the order `E` has always used: a
    /// door is aimed at, a bag is stood on, a box is the durable one, and a
    /// hearth is what you meant if none of those is there.
    fn tie(self) -> u8 {
        match self {
            Verb::None => 0,
            Verb::Door => 1,
            Verb::Bag => 2,
            Verb::Box => 3,
            Verb::Hearth => 4,
            // Last, and it costs nothing to say why: an oven stands on
            // the plane like a box, so a dead tie between the two is a
            // box and an oven in one cell, which placement already
            // forbids. The rung exists so the order is total, not because
            // anything can reach it.
            Verb::Fire => 5,
            Verb::Recycler => 6,
            Verb::Research => 7,
            // Last, and unlike `Fire`'s rung this one is genuinely
            // unreachable: a world container is not a deployable, so it
            // cannot tie with one — the two resolvers scan different
            // things and the caller only consults this one when the
            // deploy scan came back `None`. The rung exists so the order
            // stays total.
            Verb::Crate => 8,
            Verb::TechTree => 9,
            // Last, and unreachable for `Crate`'s reason twice over: a
            // loose stack is neither a deployable nor an occupant, so it
            // cannot tie with anything this function orders. The rung
            // exists so the order stays total.
            Verb::Take => 10,
            Verb::Assist => 11,
            Verb::Trade => 12,
            Verb::Swipe => 13,
            Verb::Pick => 14,
            // Unreachable for `Take`'s reason: a plant is folded in by its
            // own resolver, never scored against a deployable.
            Verb::Plant => 25,
            Verb::Work => 15,
            Verb::Talk => 16,
            Verb::Read => 17,
            Verb::Turn => 18,
            Verb::Planter => 19,
            Verb::Catcher => 26,
            Verb::Sleeper => 20,
            Verb::Shop => 21,
            Verb::Wheel => 22,
            Verb::Slots => 23,
            Verb::Sit => 24,
            Verb::Switch => 27,
            Verb::Part => 28,
            // Unreachable for `Take`'s reason: a body is folded in by its
            // own resolver, never scored against a deployable.
            Verb::Heal => 29,
            Verb::SleepingBag => 30,
            Verb::Coffer => 31,
        }
    }

    /// The noun the prompt names. Generic kinds only — `CONTENT.md` owns
    /// item names and these four name a KIND of thing.
    pub fn label(self) -> &'static str {
        match self {
            Verb::None => "",
            Verb::Door => "DOOR",
            Verb::Bag => "BACKPACK",
            Verb::Box => "BOX",
            Verb::Hearth => "HEARTH",
            Verb::Fire => "FIRE",
            Verb::Recycler => "RECYCLER",
            Verb::Research => "RESEARCH TABLE",
            Verb::Crate => "CRATE",
            Verb::TechTree => "WORKBENCH",
            // The KIND, for the same reason as every other row — and the
            // prompt overrides it with the item's own name, which is the
            // one place a generic word is not enough (the sack on the
            // ground is the same mesh whatever is in it).
            Verb::Take => "ITEM",
            Verb::Assist => "WOUNDED PLAYER",
            Verb::Heal => "PLAYER",
            Verb::Trade => "VENDOR",
            Verb::Swipe => "CARD READER",
            Verb::Pick => "PLANT",
            Verb::Plant => "CROP",
            Verb::Work => "WORK",
            Verb::Talk => "SPEAKER",
            Verb::Read => "INSCRIPTION",
            Verb::Turn => "DIAL",
            Verb::Planter => "PLANTER",
            Verb::Catcher => "WATER CATCHER",
            Verb::Sleeper => "SLEEPING PLAYER",
            Verb::Shop => "VENDING MACHINE",
            Verb::Wheel => "BIG WHEEL",
            Verb::Slots => "SLOT MACHINE",
            Verb::Sit => "SEAT",
            Verb::Switch => "SWITCH",
            Verb::Part => "POWER PART",
            Verb::SleepingBag => "SLEEPING BAG",
            Verb::Coffer => "COFFER",
        }
    }
}

/// One resolved pick.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pick {
    pub verb: Verb,
    /// A bag that is a killed animal's carcass names the species
    /// (`WireBag::species`, v84), so the prompt says what is lying there.
    pub species: Option<u8>,
    /// A bag that is an opened crate (`WireBag::is_crate`, v159), and whose:
    /// its slot (`ui::beacon::slot_of`), a plane's until the caller says.
    pub supply: Option<usize>,
    /// The archetype of the record this pick resolved, exactly as the
    /// deploy sync named it (`ARCH_BAG` for a bag, which arrives on its
    /// own lane and has no deploy record). Carried so the access verb can
    /// ask `sim_core::deploy::lockable` — the sim's own predicate — rather
    /// than matching verbs, which would be a second copy of the lockable
    /// set waiting to drift (`ui::keypad::lock_target`).
    pub arch: u8,
    /// The container handle: a bag id, or a box's packed `box_key`.
    ///
    /// `Verb::Take` puts the loose stack's id here, which is **not** sent
    /// anywhere: the take is payload-free and the sim picks (`grounditem.rs`).
    /// It is carried so the HUD can tell one stack from another between
    /// frames without re-resolving.
    pub handle: u32,
    /// What a `Verb::Take` pick is a stack OF, and how many. Zero for
    /// every other verb.
    ///
    /// On the `Pick` rather than looked up by the HUD because the prompt
    /// is composed in exactly one place, which is this file's rule for
    /// every other dynamic word in a prompt (`open`, `lit`, `locked`).
    pub item: u16,
    pub count: u16,
    /// A `Verb::Take` stack's condition, straight off the wire (v102), and
    /// what it teaches if it is a blueprint sheet. `teaches` is stamped by
    /// the caller, as `lit` is: the research table lives in `ClientCore`,
    /// and `research::blueprint_target` is the one reading of `cond`.
    pub cond: u16,
    pub teaches: Option<u16>,
    /// What a `Verb::Pick` is picking or a `Verb::Crate` opens — the
    /// terrain occupant ordinal, so the prompt can say berries or hemp, or a
    /// vault. Zero for every other verb.
    pub occupant: u8,
    /// A `Verb::Plant`'s crop, as the wire stated it (farming v2).
    pub plant: protocol::WirePlant,
    /// The hand holds a full waterskin, so `E` on a growing bed plant
    /// waters its planter. Stamped by the caller, as `lit` is.
    pub water_in_hand: bool,
    pub cx: u16,
    pub cz: u16,
    pub level: u8,
    pub loc: u8,
    /// Door state, straight off the wire — all three bits (lock v1).
    /// `has_lock` is what lets the prompt tell "bare" from "unlocked",
    /// which are the same to `E` and completely different to `L`.
    pub open: bool,
    pub locked: bool,
    pub has_lock: bool,
    /// The lock is a key lock (wire v120): a padlock, so `L` names no
    /// keypad.
    pub keyed: bool,
    /// Fire state, and the one field of a pick the resolver does not
    /// fill: whether a fire is burning lives in `ClientCore`'s own lit
    /// set rather than on the mirrored deploy record (`core.rs` says
    /// why), so the caller stamps it after resolving. False on every
    /// other verb and on a fire nobody has heard about yet, which reads
    /// as "out" — the honest default, since an unheard fire is one this
    /// client has no news of. On a `Verb::Crate`, whether THE SEVERED GATE
    /// is open (`ArcView::gate_open`), which is what unseals a vault.
    pub lit: bool,
    /// THE GATE's own station (`town::STATIONS`): anyone's to use, nobody's
    /// to take, and a recycler that pays the safe zone's share. Stamped by
    /// the caller, as `lit` is, from [`town_station`].
    pub public: bool,
    /// Minutes until a `Verb::Coffer` can be forced again, 0 for no known hour.
    pub mins: u16,
    /// Offers a speaker has that this player can still take
    /// (`ui::offer::open_count`), so the prompt says there is something to
    /// be had. Stamped by the caller, as `lit` is.
    pub offers: u8,
    /// The swing in hand would land on THIS carcass: the hand butchers and
    /// nothing nearer along the look takes the blow (`SwingPick::bag` is
    /// this pick's handle, §0ray 2). Stamped by the caller, as `lit` is, so
    /// the bag's line names the button instead of teaching the verb.
    pub butcher: bool,
    /// Squared distance from the player, and from the aim line. Diagnostics
    /// for the gate; nothing draws them.
    pub d2: f32,
    pub perp2: f32,
    /// True when the pick was AIMED at rather than merely nearest in reach.
    pub aimed: bool,
}

impl Pick {
    pub fn is_none(&self) -> bool {
        self.verb == Verb::None
    }

    /// Stamp what a `Verb::Take` sheet teaches (v102) from the research
    /// table the caller holds — `research::blueprint_target` on the stack
    /// this pick resolved, so the prompt reads `cond` exactly as the panels
    /// do. `None` for a blank, for anything that is not paper, and for
    /// every other verb.
    pub fn stamp_teaches(&mut self, rc: &sim_core::research::ResearchContent) {
        self.teaches = (self.verb == Verb::Take)
            .then(|| {
                sim_core::research::blueprint_target(
                    rc,
                    sim_core::gather::ItemStack {
                        item: self.item,
                        count: self.count,
                        cond: self.cond,
                        skin: 0,
                        ..sim_core::gather::ItemStack::EMPTY
                    },
                )
            })
            .flatten();
    }

    /// The crop a `Verb::Plant` names: `farm::LOOK_NAMES`.
    fn crop_name(&self) -> &'static str {
        sim_core::farm::LOOK_NAMES
            .get(self.plant.look as usize)
            .copied()
            .unwrap_or("CROP")
    }

    /// What `E` tends a `Verb::Plant` with (`farm::TEND_*`), or `None` when
    /// it opens a bed plant's planter instead (a ground plant has none):
    /// pick a ripe plant, clear a dead one, water a growing one — its
    /// planter's tank, or a ground plant's own soil — from a full skin in
    /// hand.
    pub fn tend(&self) -> Option<u8> {
        if self.verb != Verb::Plant {
            return None;
        }
        let p = &self.plant;
        match p.stage {
            sim_core::farm::STAGE_RIPE => Some(sim_core::farm::TEND_PICK),
            sim_core::farm::STAGE_DYING => Some(sim_core::farm::TEND_CLEAR),
            s if sim_core::farm::is_growing(s) && self.water_in_hand => {
                Some(sim_core::farm::TEND_WATER)
            }
            _ => None,
        }
    }

    /// `C` cuts a `Verb::Plant` for clones (`farm::TEND_CLONE`): only from
    /// sapling to mature, as the sim takes it.
    pub fn can_clone(&self) -> bool {
        self.verb == Verb::Plant && sim_core::farm::is_clonable(self.plant.stage)
    }

    /// A `Verb::Plant`'s readout under the prompt: crop, stage, health and
    /// genome, and whether it thirsts — `CORN SAPLING · 80% · GGYHWX`. Empty
    /// for every other verb.
    pub fn info(&self) -> String {
        if self.verb != Verb::Plant {
            return String::new();
        }
        let p = &self.plant;
        let genes = sim_core::farm::letters(p.genes);
        format!(
            "{}{}{}",
            self.info_head(),
            core::str::from_utf8(&genes).unwrap_or(""),
            if p.dry { " · NEEDS WATER" } else { "" }
        )
    }

    /// [`Self::info`] up to the genes, which the HUD draws in colour.
    pub fn info_head(&self) -> String {
        if self.verb != Verb::Plant {
            return String::new();
        }
        let p = &self.plant;
        let stage = sim_core::farm::STAGE_NAMES
            .get(p.stage as usize)
            .copied()
            .unwrap_or("");
        format!(
            "{} {} · {}% · ",
            self.crop_name(),
            stage,
            p.band as u32 * 10
        )
    }

    /// The lock's half of a door's or a box's line: nothing bare, the
    /// lock `L` opens when bolted on, and LOCKED ahead of it when armed. A
    /// key lock is a padlock and has no keypad to name (wire v120).
    fn lock_hint(&self) -> &'static str {
        match (self.has_lock, self.keyed, self.locked) {
            (false, _, _) => "",
            (true, false, false) => "  ·  [L] KEYPAD",
            (true, false, true) => "  ·  LOCKED  ·  [L] KEYPAD",
            (true, true, false) => "  ·  [L] KEY LOCK",
            (true, true, true) => "  ·  LOCKED  ·  [L] KEY LOCK",
        }
    }

    /// What the centre prompt says, or `""` for nothing in reach.
    ///
    /// The key is named in the text because that is the whole job: the
    /// reference genre's centre-screen hint is how a player learns the island
    /// has verbs at all. A door additionally reports the two bits of state the
    /// wire carries — `open` says whether `E` closes or opens it, and `locked`
    /// is stated without claiming the press will fail, because the wire
    /// carries the lock bit but never the owner and only the server knows
    /// whether this door is yours.
    /// The line under the crosshair.
    ///
    /// **`catalog` arrived with `Verb::Take`** (ground items v0) and it is
    /// the first dynamic *word* any prompt here needed rather than a
    /// dynamic state: every other row names a KIND, which is a constant,
    /// but a sack on the ground is one mesh whatever is inside it — so the
    /// item's own name is the only thing that tells a player whether to
    /// stop. `ItemCatalog::EMPTY` is a legitimate argument: a name that
    /// has not dripped in yet reads as `#id`, exactly as it does in the
    /// inventory panel, rather than making the prompt disappear.
    pub fn prompt(&self, catalog: &ItemCatalog) -> String {
        match self.verb {
            Verb::None => String::new(),
            Verb::Assist => format!(
                "HOLD [E] HELP UP · {} s · STAY STILL",
                sim_core::assist::ASSIST_TICKS / sim_core::limits::TICK_HZ as u16
            ),
            // Three states, three sentences (lock v1): a bare door says
            // nothing extra, a bolted-but-open one names its lock, and a
            // shut one says so ([`Self::lock_hint`]).
            Verb::Door => format!(
                "[E] {} DOOR{}",
                if self.open { "CLOSE" } else { "OPEN" },
                self.lock_hint()
            ),
            // The box borrows the door's whole lock grammar (locks on
            // boxes, `DOORS.md` §9.8). `E` stays the open — whether it
            // succeeds against a locked lid is the sim's verdict, never
            // this line's.
            Verb::Box if self.arch == sim_core::deploy::ARCH_TURRET => {
                format!("[E] OPEN AUTO TURRET{}", self.lock_hint())
            }
            Verb::Box => format!("[E] OPEN BOX{}", self.lock_hint()),
            // The crew keys ride the hearth's prompt because there is
            // nowhere else a player would look for them, and `L` is
            // already the access key at a door (hearth crew v1). A lock
            // bolted on turns `L` into its keypad (hearth lock v0): the
            // code is how the crew invites a hand, so JOIN would be the
            // prompt naming a press the pad answers instead.
            Verb::Hearth => format!(
                "[E] FEED HEARTH  ·  [L] {}  ·  [K] LEAVE  ·  [SHIFT+K] CLEAR CREW",
                match (self.has_lock, self.keyed) {
                    (false, _) => "JOIN CREW",
                    (true, false) => "KEYPAD",
                    (true, true) => "KEY LOCK",
                }
            ),
            // Two verbs on one thing, and both named: the panel is where
            // the wood goes and `C` is the match. The state is stated the
            // way a door's is, because it is the same question — which
            // way the second key will move it.
            // A furnace shares the verb and is named for what it is.
            Verb::Fire => format!(
                "[E] OPEN {}  ·  [C] {}",
                if self.arch == ARCH_FURNACE {
                    "FURNACE"
                } else {
                    "FIRE"
                },
                if self.lit { "PUT OUT" } else { "LIGHT" }
            ),
            // The same two keys and a different pair of words, because a
            // recycler is switched rather than lit — "LIGHT" over a
            // machine with no fire in it is the prompt lying about the
            // mechanism.
            Verb::Recycler => format!(
                "[E] OPEN {}  ·  [C] {}",
                if self.public {
                    // Rust's safe-zone recycler: it pays less than your own.
                    format!("PUBLIC RECYCLER ({}%)", sim_core::town::PUBLIC_RECYCLE_PCT)
                } else if self.arch == sim_core::deploy::ARCH_GENERATOR {
                    // The generator shares the recycler's keys: a box of
                    // fuel and a switch (`oven.rs`).
                    "SMALL GENERATOR".to_string()
                } else {
                    "RECYCLER".to_string()
                },
                if self.lit { "STOP" } else { "START" }
            ),
            Verb::Switch => format!("[E] SWITCH {}", if self.open { "OFF" } else { "ON" }),
            Verb::Part => format!(
                "{}{}  ·  WIRE TOOL: [LMB] RUN A WIRE  ·  [RMB] PULL ITS WIRES",
                part_name(self.arch),
                if self.arch == sim_core::deploy::ARCH_LIGHT && self.lit {
                    " (LIT)"
                } else {
                    ""
                }
            ),
            // The recycler's two keys (research table v1): the table is a
            // container now, so `E` opens it and `C` is the switch that
            // starts a research — and says RESEARCHING while one runs,
            // because the press would then be refused and the prompt should
            // not offer it.
            Verb::Research => format!(
                "[E] OPEN {}RESEARCH TABLE  ·  [C] {}",
                if self.public { "PUBLIC " } else { "" },
                if self.lit { "RESEARCHING" } else { "BEGIN" }
            ),
            // "TECH TREE", not "OPEN WORKBENCH": the bench holds nothing
            // and opens nothing — what `E` does here is show the tree
            // (tech tree v0), so the prompt names the thing you get.
            Verb::TechTree if self.public => "[E] TECH TREE  ·  PUBLIC WORKBENCH".to_string(),
            Verb::TechTree => "[E] TECH TREE".to_string(),
            Verb::Pick => match self.occupant {
                o if o == Occupant::Hemp as u8 => "[E] PICK HEMP",
                o if o == Occupant::WildCorn as u8 => "[E] PICK WILD CORN",
                o if o == Occupant::WildPumpkin as u8 => "[E] PICK PUMPKIN",
                o if o == Occupant::StonePile as u8 => "[E] PICK UP STONE",
                o if o == Occupant::WoodPile as u8 => "[E] PICK UP WOOD",
                o if o == Occupant::MetalPile as u8 => "[E] PICK UP METAL ORE",
                o if o == Occupant::SulfurPile as u8 => "[E] PICK UP SULFUR ORE",
                o if o == Occupant::MushroomPatch as u8 => "[E] PICK MUSHROOMS",
                _ => "[E] PICK BERRIES",
            }
            .to_string(),
            // What `E` does to a crop (farming v2), in the order the sim
            // takes it: a ripe one is picked, a dead one cleared, a growing
            // one watered from a full skin in hand, and otherwise a bed
            // plant's planter opens — a ground plant has no fallback, and
            // shows its line alone. The crop's own line is [`Self::info`].
            // From sapling to mature `C` cuts it for clones, named beside.
            Verb::Plant => {
                let e = match self.tend() {
                    Some(sim_core::farm::TEND_PICK) => format!("[E] PICK {}", self.crop_name()),
                    Some(sim_core::farm::TEND_CLEAR) => {
                        format!("[E] CLEAR DEAD {}", self.crop_name())
                    }
                    Some(_) => format!("[E] WATER {}", self.crop_name()),
                    None if self.handle != 0 => "[E] OPEN PLANTER".to_string(),
                    None => String::new(),
                };
                match (self.can_clone(), e.is_empty()) {
                    (false, _) => e,
                    (true, true) => "[C] TAKE CLONE".to_string(),
                    (true, false) => format!("{e}  ·  [C] TAKE CLONE"),
                }
            }
            Verb::Trade => "[E] TRADE".to_string(),
            Verb::Sleeper => "[E] LOOT SLEEPER".to_string(),
            Verb::SleepingBag => "[E] GIVE BAG".to_string(),
            // The HUD names the player (`heal_prompt`'s `who`); the KIND
            // stands in where no name is to hand.
            Verb::Heal => heal_prompt(catalog, self.item, self.verb.label()),
            Verb::Shop => "[E] SHOP".to_string(),
            Verb::Wheel => "[E] BET ON THE WHEEL".to_string(),
            Verb::Slots => "[E] PLAY SLOTS".to_string(),
            Verb::Sit if self.handle == sim_core::seat::SEAT_NONE as u32 => {
                "[E] STAND UP".to_string()
            }
            Verb::Sit => "[E] SIT".to_string(),
            Verb::Work => "[E] THE WORK".to_string(),
            Verb::Talk => match self.offers {
                0 => "[E] TALK".to_string(),
                1 => "[E] TALK  ·  1 OFFER".to_string(),
                n => format!("[E] TALK  ·  {n} OFFERS"),
            },
            Verb::Read => "[E] READ THE STONE".to_string(),
            Verb::Turn => format!(
                "[E] TURN DIAL {} · SHOWS {}",
                (self.handle & 0xFF) + 1,
                self.item
            ),
            Verb::Swipe if self.lit => "[E] OPEN DOOR".to_string(),
            Verb::Swipe => format!(
                "[E] SWIPE {} KEYCARD",
                ["GREEN", "BLUE", "RED"][(self.handle as usize).min(2)]
            ),
            // Not "OPEN": a loose stack has nothing to open, and the
            // count is the half of this line a player acts on — a sack
            // holding 4 cloth and a sack holding 300 metal are the same
            // picture. `×` and the same `item_label` the panels use, so
            // one item has one name everywhere.
            // A sheet names what it teaches with the panels' own words
            // (`research::teaching_label`, the spelling `stack_label` uses):
            // "Revolver Blueprint", not "Blueprint".
            // A clone on the ground names its genome as the panels do.
            Verb::Take => format!(
                "[E] TAKE {} ×{}",
                match crate::ui::research::clone_genes(
                    catalog,
                    sim_core::gather::ItemStack {
                        item: self.item,
                        count: self.count.max(1),
                        cond: self.cond,
                        skin: 0,
                        ..sim_core::gather::ItemStack::EMPTY
                    },
                ) {
                    Some(g) => crate::ui::research::clone_label(catalog, self.item, g),
                    None => crate::ui::research::teaching_label(catalog, self.item, self.teaches),
                }
                .to_uppercase(),
                self.count
            ),
            // A blade swung at it cuts more out than `E` pulls (`mobs.toml`
            // `[butcher]`). The prompt teaches the verb, and names the
            // button once the hand in it would cut this carcass — the swing
            // pick's own answer ([`BUTCHER_STEMS`] and the cast), stamped
            // by the caller.
            Verb::Bag if self.species.is_some() => format!(
                "[E] LOOT {}  ·  {}",
                species_noun(self.species.unwrap_or(sim_core::mob::MOB_PIG)),
                if self.butcher {
                    "[LMB] BUTCHER"
                } else {
                    "SWING A BLADE TO BUTCHER"
                }
            ),
            Verb::Bag if self.supply == Some(sim_core::beacon::BEACON_STAR) => {
                "[E] SEARCH THE FALLEN ROCK".to_string()
            }
            Verb::Bag if self.supply.is_some() => format!(
                "[E] OPEN {}",
                crate::ui::beacon::name(self.supply.unwrap_or_default())
            ),
            Verb::Coffer if self.lit => "[E] FORCE THE COFFER".to_string(),
            Verb::Coffer if self.mins > 0 => {
                format!("COFFER  ·  SHUT AND COLD FOR {} MIN", self.mins)
            }
            Verb::Coffer => "COFFER  ·  SHUT AND COLD".to_string(),
            Verb::Crate if self.occupant == Occupant::Vault as u8 && !self.lit => {
                VAULT_SEALED_LINE.to_string()
            }
            // Named by the panel's own title, so `[E] OPEN CACHE` opens a
            // panel that says CACHE.
            Verb::Crate => format!(
                "[E] OPEN {}",
                crate::ui::slots::world_container_title(container_occupant(self.occupant))
            ),
            v => format!("[E] OPEN {}", v.label()),
        }
    }
}

/// The world container a pick's occupant ordinal names, read back through
/// the sim's own table of them (`worldcont::occupant_of`), or
/// `Occupant::None` for an ordinal that is no container.
fn container_occupant(ordinal: u8) -> Occupant {
    (0..sim_core::limits::MAX_LOOT_TABLES)
        .map(sim_core::worldcont::occupant_of)
        .find(|&o| o != Occupant::None && o as u8 == ordinal)
        .unwrap_or(Occupant::None)
}

/// A sealed vault's line, on the prompt and when `E` is pressed at it.
pub const VAULT_SEALED_LINE: &str = "SEALED VAULT  ·  THE SEVERED GATE OPENS IT";

/// What a carcass is called on the prompt, by its wire species
/// (`WireBag::species`). Anything past the roster reads as the pig, the
/// first row, rather than as nothing.
fn species_noun(species: u8) -> &'static str {
    match species {
        sim_core::mob::MOB_WOLF => "WOLF",
        sim_core::mob::MOB_STAG => "STAG",
        sim_core::mob::MOB_STRAY => "STRAY",
        sim_core::mob::MOB_CARRIER => "CARRIER",
        sim_core::mob::MOB_LURCHER => "LURCHER",
        sim_core::mob::MOB_WARDEN => "WARDEN",
        BODY_SPECIES => "BODY",
        _ => "PIG",
    }
}

/// A player's corpse's "species" on the wire (`WireBag::species` of a
/// `BAG_KIND_BODY`): one past the animals.
const BODY_SPECIES: u8 = sim_core::mob::MOB_KINDS as u8;

/// A carcass's swing volume by its wire species: the animal's cylinder, or
/// a body's (`backpack::CORPSE_*_CM`).
fn carcass_cm(species: u8) -> Option<(u16, u16)> {
    if species == BODY_SPECIES {
        return Some((
            sim_core::backpack::CORPSE_R_CM,
            sim_core::backpack::CORPSE_H_CM,
        ));
    }
    MOB_SWING_BODY_CM.get(species as usize).copied()
}

/// What the look ray must meet to be on a bag lying where it fell, metres:
/// `(half-width, height)` of an upright square about its position. A pack
/// is a pack; a body or a carcass is its swing volume cut down to its
/// middle, no wider than a torso and no taller than a thing lying down.
/// The swing's standing cylinder is 1.7 m across for a body, and a body
/// lying against a box took the box in with it (#533).
pub fn bag_pick_m(bag: &WireBag) -> (f32, f32) {
    const PACK_M: (f32, f32) = (0.35, 0.45);
    // The elite crate's model, which it is drawn as.
    const CRATE_M: (f32, f32) = (0.55, 0.76);
    if bag.is_crate() {
        return CRATE_M;
    }
    const LYING_TOP_M: f32 = 0.4;
    const LYING_HALF_M: f32 = 0.45;
    match bag.species().and_then(carcass_cm) {
        Some((r, h)) => (
            (f32::from(r) * 0.01).min(LYING_HALF_M),
            (f32::from(h) * 0.01).min(LYING_TOP_M),
        ),
        None => PACK_M,
    }
}

/// Whether the deployable at cell (`cx`, `cz`) is one of THE GATE's own
/// stations (`town::STATIONS`, seeded on build-cell centres).
pub fn town_station(town: &sim_core::town::Town, cx: u16, cz: u16) -> bool {
    town.live
        && (0..sim_core::town::STATIONS.len()).any(|k| {
            sim_core::town::station_world(town, k).is_some_and(|(_, x, z)| {
                let cell = sim_core::build::BUILD_CELL_M;
                (x / cell) as u16 == cx && (z / cell) as u16 == cz
            })
        })
}

/// The town kiosk `E` would trade at, or a `None` pick: the nearest counter
/// within the sim's own `VEND_REACH_M`.
pub fn resolve_trade(x: f32, z: f32, town: &sim_core::town::Town) -> Pick {
    if !town.live {
        return Pick::default();
    }
    let mut best: Option<(usize, f32)> = None;
    for k in 0..sim_core::town::KIOSKS.len() {
        let Some((kx, kz)) = sim_core::town::kiosk_world(town, k) else {
            continue;
        };
        let d2 = (kx - x) * (kx - x) + (kz - z) * (kz - z);
        if d2 > sim_core::vend::VEND_REACH_M * sim_core::vend::VEND_REACH_M {
            continue;
        }
        if best.is_none_or(|(_, b)| d2 < b) {
            best = Some((k, d2));
        }
    }
    match best {
        Some((k, d2)) => Pick {
            verb: Verb::Trade,
            handle: k as u32,
            d2,
            ..Pick::default()
        },
        None => Pick::default(),
    }
}

/// The casino seat `E` would sit at, or a `None` pick: the nearest wheel
/// terminal or slot machine within the sim's own `CASINO_REACH_M`.
pub fn resolve_casino(x: f32, z: f32, town: &sim_core::town::Town) -> Pick {
    use sim_core::town;
    if !town.live {
        return Pick::default();
    }
    let reach = sim_core::casino::CASINO_REACH_M;
    let mut best: Option<(Verb, usize, f32)> = None;
    let terminals = (0..town::WHEEL_TERMINALS.len())
        .filter_map(|k| Some((Verb::Wheel, k, town::wheel_terminal_world(town, k)?)));
    let slots = (0..town::SLOT_SPOTS.len())
        .filter_map(|k| Some((Verb::Slots, k, town::slot_world(town, k)?)));
    for (verb, k, (sx, sz)) in terminals.chain(slots) {
        let d2 = (sx - x) * (sx - x) + (sz - z) * (sz - z);
        if d2 <= reach * reach && best.is_none_or(|(_, _, b)| d2 < b) {
            best = Some((verb, k, d2));
        }
    }
    match best {
        Some((verb, k, d2)) => Pick {
            verb,
            handle: k as u32,
            d2,
            ..Pick::default()
        },
        None => Pick::default(),
    }
}

/// The seat `E` would sit in, or a `None` pick: the nearest free one within
/// the sim's own `SEAT_REACH_M` — or, `seated`, the one to stand up from.
/// `taken` says whether somebody else sits in seat `k`. The stools at the
/// machines are left to [`resolve_casino`]: a player sits on one by playing.
pub fn resolve_seat(
    x: f32,
    z: f32,
    town: &sim_core::town::Town,
    seated: bool,
    taken: impl Fn(usize) -> bool,
) -> Pick {
    use sim_core::town::{self, SeatKind, SEATS};
    if !town.live {
        return Pick::default();
    }
    if seated {
        return Pick {
            verb: Verb::Sit,
            handle: sim_core::seat::SEAT_NONE as u32,
            ..Pick::default()
        };
    }
    let reach = sim_core::seat::SEAT_REACH_M;
    let mut best: Option<(usize, f32)> = None;
    for (k, seat) in SEATS.iter().enumerate() {
        if seat.kind == SeatKind::Stool || taken(k) {
            continue;
        }
        let Some((sx, sz)) = town::seat_world(town, k) else {
            continue;
        };
        let d2 = (sx - x) * (sx - x) + (sz - z) * (sz - z);
        if d2 <= reach * reach && best.is_none_or(|(_, b)| d2 < b) {
            best = Some((k, d2));
        }
    }
    match best {
        Some((k, d2)) => Pick {
            verb: Verb::Sit,
            handle: k as u32,
            d2,
            ..Pick::default()
        },
        None => Pick::default(),
    }
}

/// The work terminal `E` would open, or a `None` pick: the nearest whose row
/// has arrived, within the sim's own `WORK_REACH_M` and `spot::within`'s
/// storey.
pub fn resolve_work(
    x: f32,
    y: f32,
    z: f32,
    haven: &sim_core::terrain::Haven,
    arc: &client_core::arc::ArcView,
) -> Pick {
    let reach = sim_core::works::WORK_REACH_M;
    let mut best: Option<(usize, f32)> = None;
    for (k, w) in arc.known() {
        if !sim_core::spot::within(haven, &w.def.spot, x, y, z, reach) {
            continue;
        }
        let Some((wx, _, wz)) = sim_core::spot::world(haven, &w.def.spot) else {
            continue;
        };
        let d2 = (wx - x) * (wx - x) + (wz - z) * (wz - z);
        if best.is_none_or(|(_, b)| d2 < b) {
            best = Some((k, d2));
        }
    }
    match best {
        Some((k, d2)) => Pick {
            verb: Verb::Work,
            handle: k as u32,
            d2,
            ..Pick::default()
        },
        None => Pick::default(),
    }
}

/// The ziggurat's coffer, or a `None` pick while it counts, stands open or
/// is out of the sim's own reach.
pub fn resolve_coffer(
    [x, y, z]: [f32; 3],
    haven: &sim_core::terrain::Haven,
    mark: Option<&protocol::WireBeacon>,
    cold: u32,
    tick: f64,
) -> Pick {
    use crate::ui::beacon::Coffer;
    use sim_core::beacon::{COFFER_REACH_M, COFFER_SPOT};
    if !sim_core::spot::within(haven, &COFFER_SPOT, x, y, z, COFFER_REACH_M) {
        return Pick::default();
    }
    match crate::ui::beacon::coffer(mark, cold, tick) {
        Some(c) => Pick {
            verb: Verb::Coffer,
            lit: c == Coffer::Force,
            mins: match c {
                Coffer::Cold(Some(m)) => m,
                _ => 0,
            },
            ..Pick::default()
        },
        None => Pick::default(),
    }
}

/// The nearest of `spots` within `reach`, by the sim's own `spot::within`.
fn nearest_spot(
    x: f32,
    y: f32,
    z: f32,
    haven: &sim_core::terrain::Haven,
    reach: f32,
    spots: impl Iterator<Item = (u32, sim_core::spot::Spot)>,
) -> Option<(u32, f32)> {
    let mut best: Option<(u32, f32)> = None;
    for (handle, spot) in spots {
        if !sim_core::spot::within(haven, &spot, x, y, z, reach) {
            continue;
        }
        let Some((wx, _, wz)) = sim_core::spot::world(haven, &spot) else {
            continue;
        };
        let d2 = (wx - x) * (wx - x) + (wz - z) * (wz - z);
        if best.is_none_or(|(_, b)| d2 < b) {
            best = Some((handle, d2));
        }
    }
    best
}

/// The speaker, stone or dial `E` would use, or a `None` pick: the nearest
/// within the sim's reach for each, a dial winning a tie (it is the
/// smallest thing, and you are standing at it on purpose).
pub fn resolve_lore(
    x: f32,
    y: f32,
    z: f32,
    haven: &sim_core::terrain::Haven,
    lore: &client_core::arc::LoreView,
) -> Pick {
    let dials = lore.known_mechs().flat_map(|(k, m)| {
        let def = sim_core::mech::MechDef {
            spot: m.spot,
            dials: m.n_dials,
            ..Default::default()
        };
        (0..m.n_dials as usize).map(move |d| {
            (
                ((k as u32) << 8) | d as u32,
                sim_core::mech::dial_spot(&def, d),
            )
        })
    });
    if let Some((h, d2)) = nearest_spot(x, y, z, haven, sim_core::mech::DIAL_REACH_M, dials) {
        let m = &lore.mechs[(h >> 8) as usize];
        return Pick {
            verb: Verb::Turn,
            handle: h,
            item: m.dials[(h & 0xFF) as usize] as u16,
            d2,
            ..Pick::default()
        };
    }
    let reach = sim_core::lore::LORE_REACH_M;
    let talk = nearest_spot(
        x,
        y,
        z,
        haven,
        reach,
        lore.known_speakers().map(|(k, s)| (k as u32, s.spot)),
    );
    let read = nearest_spot(
        x,
        y,
        z,
        haven,
        reach,
        lore.known_inscriptions().map(|(k, s)| (k as u32, s.spot)),
    );
    match (talk, read) {
        (Some((h, d2)), r) if r.is_none_or(|(_, rd)| d2 <= rd) => Pick {
            verb: Verb::Talk,
            handle: h,
            d2,
            ..Pick::default()
        },
        (_, Some((h, d2))) => Pick {
            verb: Verb::Read,
            handle: h,
            d2,
            ..Pick::default()
        },
        _ => Pick::default(),
    }
}

/// The ziggurat reader or lever `E` would use, or a `None` pick: the
/// nearest within the sim's own `SWIPE_REACH_M`, on its own floor.
pub fn resolve_swipe(x: f32, y: f32, z: f32, zig: &sim_core::monument::Ziggurat) -> Pick {
    if !zig.live {
        return Pick::default();
    }
    let reach = sim_core::monument::SWIPE_REACH_M;
    let mut best: Option<(usize, bool, f32)> = None;
    for d in 0..sim_core::monument::CARD_DOORS {
        for inside in [false, true] {
            let Some((rx, ry, rz)) = sim_core::monument::reader_world(zig, d, inside) else {
                continue;
            };
            let d2 = (rx - x) * (rx - x) + (rz - z) * (rz - z);
            if d2 > reach * reach || (ry - y).abs() > 2.0 {
                continue;
            }
            if best.is_none_or(|(_, _, b)| d2 < b) {
                best = Some((d, inside, d2));
            }
        }
    }
    match best {
        Some((d, lever, d2)) => Pick {
            verb: Verb::Swipe,
            handle: d as u32,
            lit: lever,
            d2,
            ..Pick::default()
        },
        None => Pick::default(),
    }
}

/// The loose stack nearest the feet within the sim's `LOOT_REACH_M`, or a
/// `None` pick — [`resolve_take_aimed`] with no look. Ties go to the lower
/// index, `grounditem::nearest`'s rule.
pub fn resolve_take(x: f32, z: f32, items: &[protocol::event::WireGItem]) -> Pick {
    resolve_take_aimed(x, z, None, items)
}

/// How far off the look ray a loose stack may sit and still be the one the
/// crosshair is on, metres. Half the gap two stacks out of one barrel
/// usually land apart (`grounditem::SCATTER_R_M`), so neighbours split.
pub const TAKE_AIM_RADIUS_M: f32 = 0.45;

/// Where on a loose stack the crosshair aims: this far over its rest point,
/// roughly the middle of the drawn sack.
const TAKE_AIM_LIFT_M: f32 = 0.15;

/// The loose stack `E` would take, or a `None` pick.
///
/// `sight` is the eye and its unit look direction. Among the stacks in
/// reach, one whose middle lies within [`TAKE_AIM_RADIUS_M`] of the look
/// ray, in front of the eye, is aimed, and the one closest to the ray
/// wins. With none aimed, the nearest to the feet. The take sends the
/// pick's id (`encode_action_pickup`), so the sim lifts this stack.
///
/// Reach is the sim's own `LOOT_REACH_M`, planar from the feet, so the
/// prompt cannot promise a take the sim will refuse for distance.
pub fn resolve_take_aimed(
    x: f32,
    z: f32,
    sight: Option<([f32; 3], [f32; 3])>,
    items: &[protocol::event::WireGItem],
) -> Pick {
    resolve_take_aimed_where(x, z, sight, items, |_| true)
}

/// [`resolve_take_aimed`] over the stacks `clear` passes — the shard's hand
/// test (`sim_core::reach`), so a stack behind a wall is not named.
fn resolve_take_aimed_where(
    x: f32,
    z: f32,
    sight: Option<([f32; 3], [f32; 3])>,
    items: &[protocol::event::WireGItem],
    clear: impl Fn(&protocol::event::WireGItem) -> bool,
) -> Pick {
    // (index, rank, d2): rank is the ray offset² for an aimed stack and
    // infinity for one merely in reach.
    let mut best: Option<(usize, f32, f32)> = None;
    for (i, g) in items.iter().enumerate() {
        let (gx, gz) = (g.qx as f32 * POS_XZ_Q, g.qz as f32 * POS_XZ_Q);
        let (dx, dz) = (gx - x, gz - z);
        let d2 = dx * dx + dz * dz;
        if d2 > LOOT_REACH_M * LOOT_REACH_M || !clear(g) {
            continue;
        }
        let rank = sight
            .and_then(|(eye, dir)| {
                let gy = g.qy as f32 * sim_core::movement::POS_Y_Q + TAKE_AIM_LIFT_M;
                let v = [gx - eye[0], gy - eye[1], gz - eye[2]];
                let t = v[0] * dir[0] + v[1] * dir[1] + v[2] * dir[2];
                let perp2 = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]) - t * t;
                (t > 0.0 && perp2 <= TAKE_AIM_RADIUS_M * TAKE_AIM_RADIUS_M).then_some(perp2)
            })
            .unwrap_or(f32::INFINITY);
        let better = match best {
            None => true,
            Some((_, br, bd2)) => rank < br || (rank == br && d2 < bd2),
        };
        if better {
            best = Some((i, rank, d2));
        }
    }
    match best {
        Some((i, rank, d2)) => Pick {
            verb: Verb::Take,
            handle: items[i].id,
            item: items[i].item,
            count: items[i].count,
            cond: items[i].cond,
            d2,
            aimed: rank.is_finite(),
            ..Pick::default()
        },
        None => Pick::default(),
    }
}

/// What `E` takes once an arrow standing in a body may be in reach too: an
/// aimed loose stack ([`resolve_take_aimed`]) outright, else the nearer of
/// the nearest stack and that arrow, ties to the stack — the sim's own rule
/// (`World::pull_arrow`). `body_at` puts a body's feet in world XZ, or
/// `None` for one this client is not drawing; the player's own body stands
/// where they do. A pulled arrow's pick carries handle 0, so the take sends
/// no stack id and the sim pulls it.
pub fn resolve_take_or_pull(
    x: f32,
    z: f32,
    sight: Option<([f32; 3], [f32; 3])>,
    items: &[protocol::event::WireGItem],
    lodged: &[protocol::WireLodged],
    mut body_at: impl FnMut(u32) -> Option<(f32, f32)>,
    clear: impl Fn(&protocol::event::WireGItem) -> bool,
) -> Pick {
    let take = resolve_take_aimed_where(x, z, sight, items, clear);
    if take.aimed {
        return take;
    }
    let take_d2 = if take.verb == Verb::Take {
        take.d2
    } else {
        f32::INFINITY
    };
    let mut best: Option<(u16, f32)> = None;
    for a in lodged {
        let Some((bx, bz)) = body_at(a.host) else {
            continue;
        };
        let (dx, dz) = (bx - x, bz - z);
        let d2 = dx * dx + dz * dz;
        if d2 <= LOOT_REACH_M * LOOT_REACH_M && best.is_none_or(|(_, b)| d2 < b) {
            best = Some((a.item, d2));
        }
    }
    match best {
        Some((item, d2)) if d2 < take_d2 => Pick {
            verb: Verb::Take,
            item,
            count: 1,
            d2,
            ..Pick::default()
        },
        _ => take,
    }
}

/// Where the player is and where they are looking, in world XZ.
#[derive(Clone, Copy, Debug)]
pub struct Aim<'a> {
    pub x: f32,
    pub z: f32,
    pub fx: f32,
    pub fz: f32,
    pub reach: f32,
    pub radius: f32,
    /// The eye's own ray, when the caller has one: a deployable placed
    /// freely is then picked only when the crosshair is ON it ([`Sight`]).
    pub sight: Option<Sight<'a>>,
    /// The collision index, when the caller has one: where a door hung in
    /// an edge the grid cannot name is (`deploy::posed_insert`).
    pub cols: Option<&'a sim_core::collide::ColIndex>,
    /// This player's own bags (`ClientCore::own_bags`, `SUB_BAGS`): a bag
    /// deployable at one of these addresses is [`Verb::SleepingBag`], and
    /// any other bag is not offered. Empty by default.
    pub own_bags: &'a [BagAnchor],
}

impl Aim<'_> {
    /// The ordinary aim: feet position, facing, and both defaults.
    pub fn new(x: f32, z: f32, fx: f32, fz: f32) -> Self {
        Self {
            x,
            z,
            fx,
            fz,
            reach: REACH_M,
            radius: AIM_RADIUS_M,
            sight: None,
            cols: None,
            own_bags: &[],
        }
    }
}

/// Whether a bag at (`cx`, `cz`, `level`) is on the player's own list — the
/// death screen's address (`deploy::Deploys::claim_bag_at`), so the bag `E`
/// offers to give is the one the sim will move.
pub fn own_bag(own: &[BagAnchor], cx: u16, cz: u16, level: u8) -> bool {
    own.iter().any(|b| (b.cx, b.cz, b.level) == (cx, cz, level))
}

/// What the eye looks along, for the deployables `E` has to be LOOKED AT
/// rather than merely stood near — every body deployable, since free
/// placement put them anywhere in a cell. The reference genre's prompt is a
/// raycast: the crosshair on the box opens the box, and the crosshair on the
/// ground beside a fire does not offer the fire (the 2026-10-02 playtest
/// read that as the fire being somewhere other than where it was drawn).
#[derive(Clone, Copy)]
pub struct Sight<'a> {
    pub eye: [f32; 3],
    /// Unit look direction.
    pub dir: [f32; 3],
    /// `(bottom, top)` of a body deployable as the renderer stands it — its
    /// floor (`sim_core::deploy::body_base_y`) and that plus its drawn
    /// height. The ui tier holds no render table, so the caller lends it.
    pub span: &'a dyn Fn(&DeployRec, u8) -> (f32, f32),
    /// Whether the shard would let this hand reach a container in the box
    /// store — the same storey, nothing built in the way
    /// (`sim_core::reach`). `None` offers on the look alone. Lent like
    /// `span`, because the ui tier holds no collision index.
    pub reach: Option<ReachTest<'a>>,
    /// The same for a thing lying where it fell — a bag, a sleeper, a loose
    /// stack — named by its quantized position and, for an arrow stuck in
    /// something, its flight (`[0; 3]` otherwise).
    pub lying: Option<LyingTest<'a>>,
}

/// [`Sight::reach`]'s lent test: may this hand reach that record?
pub type ReachTest<'a> = &'a dyn Fn(&DeployRec, u8) -> bool;

/// [`Sight::lying`]'s lent test: may this hand reach the thing at `q`?
pub type LyingTest<'a> = &'a dyn Fn((i32, i32, i32), [i8; 3]) -> bool;

impl core::fmt::Debug for Sight<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Sight")
            .field("eye", &self.eye)
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

/// How far past a deployable's own box the look ray still counts as on it,
/// metres — a little forgiveness on a bedroll a third of a metre tall.
pub const SIGHT_SLACK_M: f32 = 0.1;

/// Where along the look ray the eye first meets the box `rect × [bottom,
/// top]` (grown by [`SIGHT_SLACK_M`]), or `None`. The ray goes into the
/// rectangle's own frame and meets three slabs — the turned box tested as a
/// box, the way the sim's collision walks test it.
pub fn sight_hit(s: &Sight<'_>, rect: &Rect, bottom: f32, top: f32) -> Option<f32> {
    let m = SIGHT_SLACK_M;
    let (ox, oz) = rect.local(s.eye[0], s.eye[2]);
    let dx = s.dir[0] * rect.c - s.dir[2] * rect.s;
    let dz = s.dir[0] * rect.s + s.dir[2] * rect.c;
    let mut t0 = 0.0f32;
    let mut t1 = f32::INFINITY;
    for (o, d, lo, hi) in [
        (ox, dx, -rect.hw - m, rect.hw + m),
        (s.eye[1], s.dir[1], bottom - m, top + m),
        (oz, dz, -rect.hd - m, rect.hd + m),
    ] {
        if d.abs() < 1e-9 {
            if o < lo || o > hi {
                return None;
            }
            continue;
        }
        let (a, b) = ((lo - o) / d, (hi - o) / d);
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        t0 = t0.max(a);
        t1 = t1.min(b);
        if t0 > t1 {
            return None;
        }
    }
    Some(t0)
}

/// The doorway a door hangs in, on the ground: its cell's low-x or low-z
/// edge, a wall's thickness deep — or, for a doorway the grid cannot name
/// (its address spells the doorway's id, freeform W4), the strip along that
/// doorway's own run about its middle.
fn doorway_rect(rec: &DeployRec, cols: Option<&sim_core::collide::ColIndex>) -> Rect {
    let c = sim_core::build::BUILD_CELL_M;
    let t = sim_core::collide::WALL_THICKNESS_M * 0.5;
    if let Some(at) =
        cols.and_then(|k| sim_core::deploy::posed_insert(k, rec.cx, rec.cz, rec.level, rec.loc))
    {
        // Local +x, `(c, −s)`, along the run.
        return Rect {
            x: at.x,
            z: at.z,
            hw: c * 0.5,
            hd: t,
            s: -at.run.1,
            c: at.run.0,
        };
    }
    let (x0, z0) = (rec.cx as f32 * c, rec.cz as f32 * c);
    if rec.loc == sim_core::build::LOC_EDGE_XLO {
        Rect::aligned(x0 - t, z0, x0 + t, z0 + c)
    } else {
        Rect::aligned(x0, z0 - t, x0 + c, z0 + t)
    }
}

/// Where an open hinged door's leaves stand, on the ground: swung off their
/// hinge posts into the cell, as `render::structures` draws them. A door's
/// one leaf is the doorway's width off its low post; a double door's two are
/// half the frame's each, one off either post. Aiming at the open door you
/// just walked through is aiming at one of these, not at the empty doorway
/// beside it. `None` for a door with nothing standing open (a garage door is
/// up in its header).
fn open_leaf_rects(
    arch: u8,
    rec: &DeployRec,
    cols: Option<&sim_core::collide::ColIndex>,
) -> [Option<Rect>; 2] {
    let c = sim_core::build::BUILD_CELL_M;
    let w = sim_core::deploy::insert_thickness(arch);
    match arch {
        ARCH_DOOR => {
            let post = sim_core::collide::DOOR_POST_W_M;
            [
                Some(open_leaf_rect(rec, cols, c - 2.0 * post, post + w * 0.5)),
                None,
            ]
        }
        ARCH_DOUBLE_DOOR => {
            let rim = sim_core::collide::FRAME_RIM_M;
            let d = c * 0.5 - rim;
            [rim + w * 0.5, c - rim - w * 0.5].map(|at| Some(open_leaf_rect(rec, cols, d, at)))
        }
        _ => [None; 2],
    }
}

/// One open leaf `d` wide, its middle `hinge` along the edge from the low end.
fn open_leaf_rect(
    rec: &DeployRec,
    cols: Option<&sim_core::collide::ColIndex>,
    d: f32,
    hinge: f32,
) -> Rect {
    let c = sim_core::build::BUILD_CELL_M;
    let w = sim_core::deploy::insert_thickness(ARCH_DOOR);
    if let Some(at) =
        cols.and_then(|k| sim_core::deploy::posed_insert(k, rec.cx, rec.cz, rec.level, rec.loc))
    {
        // The doorway's root frame: +z the run, +x `(run.z, −run.x)`, the
        // side an open leaf lies on (`edge_insert_local`).
        let (rx, rz) = at.run;
        let (along, out) = (hinge - c * 0.5, d * 0.5);
        return Rect {
            x: at.x + rx * along + rz * out,
            z: at.z + rz * along - rx * out,
            hw: d * 0.5,
            hd: w * 0.5,
            s: rx,
            c: rz,
        };
    }
    let (x0, z0) = (rec.cx as f32 * c, rec.cz as f32 * c);
    if rec.loc == sim_core::build::LOC_EDGE_XLO {
        Rect::aligned(x0, z0 + hinge - w * 0.5, x0 + d, z0 + hinge + w * 0.5)
    } else {
        Rect::aligned(x0 + hinge - w * 0.5, z0, x0 + hinge + w * 0.5, z0 + d)
    }
}

/// Best-so-far, as scalars rather than a candidate struct, so the sweep
/// allocates nothing.
struct Best {
    aimed: bool,
    d2: f32,
    tie: u8,
}

impl Best {
    /// Score one candidate at world XZ; answer whether it takes the lead,
    /// filling the shared fields of `out` if it does.
    #[allow(clippy::too_many_arguments)]
    fn wins(
        &mut self,
        out: &mut Pick,
        aim: &Aim<'_>,
        f: (f32, f32),
        verb: Verb,
        x: f32,
        z: f32,
        hit: Option<f32>,
    ) -> bool {
        let seen = hit.is_some();
        let (dx, dz) = (x - aim.x, z - aim.z);
        let d2 = dx * dx + dz * dz;
        if d2 > aim.reach * aim.reach {
            return false; // out of the server's reach
        }
        // Projection onto the look direction. Positive means in front; the
        // perpendicular offset is only meaningful there, which is why `aimed`
        // requires it. A deployable the eye's ray actually meets (`seen`) is
        // aimed at by definition.
        let t = dx * f.0 + dz * f.1;
        let (px, pz) = (dx - t * f.0, dz - t * f.1);
        let perp2 = px * px + pz * pz;
        // A zero radius means only the ray counts: a thing lying exactly on
        // the look line (`perp2 == 0`) is not aimed at by `0 <= 0`.
        let aimed = seen || (aim.radius > 0.0 && t > 0.0 && perp2 <= aim.radius * aim.radius);
        let tie = verb.tie();
        // Inside the aimed rank, a thing the eye's ray meets is as near as
        // where the ray meets it: the first thing hit, as a raycast answers.
        // A body lying in front of a box is nearer on the ground and further
        // along the look that clears it to the box (#533). With an eye in
        // hand everything aimed is met by the ray, so the rank is one metric.
        let key = hit.map_or(d2, |t| t * t);
        // Rank first, then distance inside the rank, then the old order.
        if self.aimed && !aimed {
            return false;
        }
        if aimed == self.aimed {
            if key > self.d2 {
                return false;
            }
            if key == self.d2 && tie >= self.tie {
                return false;
            }
        }
        self.aimed = aimed;
        self.d2 = key;
        self.tie = tie;
        out.verb = verb;
        out.d2 = d2;
        out.perp2 = perp2;
        out.aimed = aimed;
        // Only a bag's branch names what it is; any other winner clears it.
        out.species = None;
        out.supply = None;
        true
    }
}

/// Resolve what `E` is pointed at.
///
/// `have` is `ClientCore::deploy_defs_have`: a row past it has not dripped in
/// and its archetype is unknown, so it is skipped rather than read as
/// `DeployDef::INERT`'s bag — offering a verb on a guess is how a prompt ends
/// up naming a thing that is not there.
pub fn resolve(
    aim: Aim<'_>,
    deploys: &[DeployRec],
    defs: &DeployContent,
    have: u16,
    bags: &[WireBag],
) -> Pick {
    let mut out = Pick::default();
    let mut best = Best {
        aimed: false,
        d2: f32::INFINITY,
        tie: u8::MAX,
    };
    // Normalise once. A zero-length look direction is not a reason to refuse
    // to answer — the segment collapses to the player's own position and the
    // metric degrades to plain nearest-wins.
    let flen = (aim.fx * aim.fx + aim.fz * aim.fz).sqrt();
    let f = if flen > 0.0 {
        (aim.fx / flen, aim.fz / flen)
    } else {
        (0.0, 0.0)
    };
    for rec in deploys {
        if (rec.row as u16) >= have {
            continue;
        }
        let arch = defs.defs[rec.row as usize].arch;
        let verb = match arch {
            ARCH_DOOR
            | ARCH_DOUBLE_DOOR
            | ARCH_GARAGE_DOOR
            | sim_core::deploy::ARCH_WINDOW_SHUTTER => Verb::Door,
            // A turret is loaded like a box: E opens its rounds.
            ARCH_BOX | sim_core::deploy::ARCH_BOX_LARGE | sim_core::deploy::ARCH_TURRET => {
                Verb::Box
            }
            ARCH_HEARTH => Verb::Hearth,
            ARCH_FIRE | ARCH_FURNACE => Verb::Fire,
            ARCH_RECYCLER => Verb::Recycler,
            sim_core::deploy::ARCH_PLANTER => Verb::Planter,
            sim_core::deploy::ARCH_CATCHER => Verb::Catcher,
            sim_core::deploy::ARCH_GENERATOR => Verb::Recycler,
            sim_core::deploy::ARCH_SWITCH => Verb::Switch,
            sim_core::deploy::ARCH_SOLAR
            | sim_core::deploy::ARCH_BATTERY
            | sim_core::deploy::ARCH_SPLITTER
            | sim_core::deploy::ARCH_COMBINER
            | sim_core::deploy::ARCH_LIGHT => Verb::Part,
            sim_core::deploy::ARCH_VENDING => Verb::Shop,
            ARCH_RESEARCH => Verb::Research,
            ARCH_WORKBENCH | ARCH_WORKBENCH2 | ARCH_WORKBENCH3 => Verb::TechTree,
            ARCH_BAG if own_bag(aim.own_bags, rec.cx, rec.cz, rec.level) => Verb::SleepingBag,
            _ => continue,
        };
        // A box is addressed by its packed cell. `box_key(0, 0, 0, 0)` is 0 and
        // 0 is the reserved "no container" handle, which is why the SIM
        // refuses to place a box there (`deploy.rs`). A record carrying it is
        // one this client should not have, so it is not offered at all —
        // better than a prompt for a box the key would decline to open.
        let mut handle = 0u32;
        if verb == Verb::Box
            || verb == Verb::Fire
            || verb == Verb::Recycler
            || verb == Verb::Planter
            || verb == Verb::Catcher
            || verb == Verb::Shop
            || verb == Verb::Research
            || verb == Verb::Switch
            || verb == Verb::Part
        {
            handle = box_key(rec.cx, rec.cz, rec.level, rec.loc);
            if handle == 0 {
                continue;
            }
        }
        // Reach is measured to where the thing stands — its own centre for
        // a deployable placed freely, the doorway's middle for a door —
        // which is the metric `deploy.rs`'s `box_in_reach` and the door's
        // own gate use.
        // A door is aimed at where it hangs, its edge's middle: two doors
        // share a cell (an airlock's front and inner door), and scored at
        // the centre they tie exactly, so the second could never be picked.
        // The shard measures a door's reach to the same point
        // (`DeployRec::hand_xz`), and refuses one on another storey or
        // behind a floor, so neither is offered.
        let (x, z, r) = if verb == Verb::Door {
            let (hx, hz) = match aim.cols {
                Some(cols) => rec.hand_xz(cols),
                None => sim_core::build::anchor(rec.cx, rec.cz, rec.loc),
            };
            (hx, hz, aim.reach.min(LOOT_REACH_M))
        } else {
            let (x, z) = rec.xz();
            (x, z, aim.reach)
        };
        // Out of reach on the flat is out, before anything dearer is asked:
        // every record in the store passes here each frame, and the hand's
        // line-of-sight walk below is up to `HAND_SAMPLES` collision taps.
        if (x - aim.x) * (x - aim.x) + (z - aim.z) * (z - aim.z) > r * r {
            continue;
        }
        // Anything placed freely is picked by looking at it, when there is
        // an eye to look with: the box the ray meets, not the nearest box.
        let mut seen = None;
        // A door too, when there is an eye: the crosshair on its doorway,
        // as in Rust. Picked by standing near it, a door behind you or
        // beside you swung on `E` (operator, 2026-10-20).
        if verb == Verb::Door {
            if let Some(s) = aim.sight.as_ref() {
                let (bottom, top) = (s.span)(rec, arch);
                if s.reach.is_some_and(|r| !r(rec, arch)) {
                    continue;
                }
                let gap = sight_hit(s, &doorway_rect(rec, aim.cols), bottom, top);
                // Open, the leaf is where the door is drawn: the crosshair
                // on it closes it, as well as the crosshair in the gap.
                let leaves = if rec.open {
                    open_leaf_rects(arch, rec, aim.cols)
                } else {
                    [None; 2]
                };
                let met = leaves.iter().flatten().fold(gap, |best, leaf| {
                    match (best, sight_hit(s, leaf, bottom, top)) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    }
                });
                let Some(t) = met else {
                    continue;
                };
                seen = Some(t);
            }
        } else {
            if let Some(s) = aim.sight.as_ref() {
                let Some(rect) = rec.rect(arch) else {
                    continue;
                };
                let (bottom, top) = (s.span)(rec, arch);
                let Some(t) = sight_hit(s, &rect, bottom, top) else {
                    continue;
                };
                // A container the shard would refuse through a wall or a
                // floor is not offered: `E` there would only be told no.
                if handle != 0 && s.reach.is_some_and(|r| !r(rec, arch)) {
                    continue;
                }
                seen = Some(t);
            }
        }
        if !best.wins(&mut out, &aim, f, verb, x, z, seen) {
            continue;
        }
        out.arch = arch;
        out.handle = handle;
        out.cx = rec.cx;
        out.cz = rec.cz;
        out.level = rec.level;
        out.loc = rec.loc;
        out.open = rec.open;
        out.locked = rec.locked;
        out.has_lock = rec.has_lock;
        out.keyed = rec.keyed;
    }

    let lying = aim.sight.as_ref().and_then(|s| s.lying);
    for bag in bags {
        // A bag carries a world position, not a grid cell — it is dropped
        // where its owner died.
        let x = bag.qx as f32 * sim_core::movement::POS_XZ_Q;
        let z = bag.qz as f32 * sim_core::movement::POS_XZ_Q;
        // The shard loots a bag inside `LOOT_REACH_M` (`Bags::in_reach`),
        // shorter than a station's arm: offered past it, `E` is told no.
        // Asked first, so a far bag never pays for the walk below.
        let r = aim.reach.min(LOOT_REACH_M);
        if (x - aim.x) * (x - aim.x) + (z - aim.z) * (z - aim.z) > r * r {
            continue;
        }
        // Not offered where the shard would refuse it: behind a wall, under
        // a floor.
        if lying.is_some_and(|r| !r((bag.qx, bag.qy, bag.qz), [0; 3])) {
            continue;
        }
        // With the eye's ray in hand a bag is aimed at only when the ray
        // meets it, as a box is: a pack or a body lying on the floor in
        // front of a box is under the look, not on it, and taking it for
        // aimed handed it every `E` meant for the box (#533, #540). Missed
        // by the ray it still wins when nothing aimed is in reach.
        let mut bag_aim = aim;
        bag_aim.reach = r;
        let mut seen = None;
        if let Some(s) = aim.sight.as_ref() {
            let (r, h) = bag_pick_m(bag);
            let y = bag.qy as f32 * sim_core::movement::POS_Y_Q;
            seen = sight_hit(s, &Rect::new(x, z, r, r, 0), y, y + h);
            bag_aim.radius = 0.0;
        }
        if !best.wins(&mut out, &bag_aim, f, Verb::Bag, x, z, seen) {
            continue;
        }
        out.arch = ARCH_BAG;
        out.handle = bag.id;
        out.species = bag.species();
        out.supply = bag.is_crate().then_some(sim_core::beacon::BEACON_PLANE);
        out.cx = 0;
        out.cz = 0;
        out.level = 0;
        out.loc = 0;
        out.open = false;
        out.locked = false;
        out.has_lock = false;
        out.keyed = false;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_core::build::BUILD_CELL_M;
    use sim_core::deploy::{DeployDef, ARCH_BAG};

    fn defs_with(arches: &[u8]) -> (DeployContent, u16) {
        let mut d = DeployContent::EMPTY;
        for (i, &arch) in arches.iter().enumerate() {
            d.defs[i] = DeployDef {
                arch,
                ..DeployDef::INERT
            };
        }
        d.def_count = arches.len() as u16;
        (d, arches.len() as u16)
    }

    fn rec(cx: u16, cz: u16, row: u8) -> DeployRec {
        DeployRec {
            cx,
            cz,
            level: 0,
            loc: 0,
            pose: Default::default(),
            row,
            owner: 1,
            hp: 100,
            uh: 0,
            open: false,
            locked: false,
            has_lock: false,
            dmg: 0,
            keyed: false,
            skin: 0,
        }
    }

    /// Cell centre of (cx, cz), so a test can stand exactly somewhere.
    fn centre(cx: u16, cz: u16) -> (f32, f32) {
        (
            cx as f32 * BUILD_CELL_M + BUILD_CELL_M * 0.5,
            cz as f32 * BUILD_CELL_M + BUILD_CELL_M * 0.5,
        )
    }

    /// A sleeping bag is offered only when it is on your own list: `E` gives
    /// it away (`Verb::SleepingBag`). Somebody else's, or yours at another
    /// address, offers nothing, so a box behind it still wins.
    #[test]
    fn only_your_own_sleeping_bag_offers_the_give() {
        let (defs, have) = defs_with(&[ARCH_BAG, ARCH_BOX]);
        let (x, z) = centre(5, 5);
        let bag = rec(5, 5, 0);
        let own = [BagAnchor {
            cx: 5,
            cz: 5,
            level: 0,
            ready: true,
            wait_s: 0,
        }];
        let mut aim = Aim::new(x, z - 0.5, 0.0, 1.0);
        aim.own_bags = &own;
        let p = resolve(aim, &[bag], &defs, have, &[]);
        assert_eq!(p.verb, Verb::SleepingBag);
        assert_eq!((p.cx, p.cz, p.level), (5, 5, 0));
        assert_eq!(p.prompt(&ItemCatalog::EMPTY), "[E] GIVE BAG");

        // Not yours: nothing.
        let p = resolve(Aim::new(x, z - 0.5, 0.0, 1.0), &[bag], &defs, have, &[]);
        assert!(p.is_none(), "somebody else's bag offered a verb");
        // Yours, but somewhere else: nothing here either.
        let elsewhere = [BagAnchor { cx: 6, ..own[0] }];
        let mut aim = Aim::new(x, z - 0.5, 0.0, 1.0);
        aim.own_bags = &elsewhere;
        assert!(resolve(aim, &[bag], &defs, have, &[]).is_none());
        // A stranger's bag beside a box: the box.
        let boxed = rec(5, 6, 1);
        let p = resolve(
            Aim::new(x, z - 0.5, 0.0, 1.0),
            &[bag, boxed],
            &defs,
            have,
            &[],
        );
        assert_eq!(p.verb, Verb::Box);
    }

    #[test]
    fn nothing_in_reach_is_no_verb_and_no_prompt() {
        let (defs, have) = defs_with(&[ARCH_BOX]);
        let far = [rec(100, 100, 0)];
        let p = resolve(Aim::new(0.0, 0.0, 0.0, 1.0), &far, &defs, have, &[]);
        assert!(p.is_none());
        assert_eq!(p.prompt(&ItemCatalog::EMPTY), "");
    }

    /// An airlock hangs two doors in one cell, on two of its edges: each is
    /// picked by looking at it, from inside the cell or from either side.
    #[test]
    fn two_doors_in_one_cell_are_each_picked_by_looking_at_them() {
        use sim_core::build::{LOC_EDGE_XLO, LOC_EDGE_ZLO};
        let (defs, have) = defs_with(&[ARCH_DOOR]);
        let front = DeployRec {
            loc: LOC_EDGE_XLO,
            ..rec(5, 5, 0)
        };
        let inner = DeployRec {
            loc: LOC_EDGE_ZLO,
            ..rec(5, 5, 0)
        };
        let (x0, z0) = (5.0 * BUILD_CELL_M, 5.0 * BUILD_CELL_M);
        for recs in [[front, inner], [inner, front]] {
            // Inside the cell, facing west at the front door, then north
            // at the inner one.
            let (x, z) = (x0 + 0.65, z0 + 0.65);
            let p = resolve(Aim::new(x, z, -1.0, 0.8), &recs, &defs, have, &[]);
            assert_eq!((p.verb, p.loc), (Verb::Door, LOC_EDGE_XLO));
            let p = resolve(Aim::new(x, z, 0.8, -1.0), &recs, &defs, have, &[]);
            assert_eq!((p.verb, p.loc), (Verb::Door, LOC_EDGE_ZLO));
            // From outside each, facing it.
            let p = resolve(
                Aim::new(x0 - 1.0, z0 + 1.5, 1.0, 0.0),
                &recs,
                &defs,
                have,
                &[],
            );
            assert_eq!(p.loc, LOC_EDGE_XLO);
            let p = resolve(
                Aim::new(x0 + 1.5, z0 - 0.65, 0.0, 1.0),
                &recs,
                &defs,
                have,
                &[],
            );
            assert_eq!(p.loc, LOC_EDGE_ZLO);
        }
    }

    /// The judge's case, and the whole reason for two ranks: standing between
    /// a hearth and a box, whichever you LOOK at wins.
    #[test]
    fn aim_beats_proximity() {
        let (defs, have) = defs_with(&[ARCH_HEARTH, ARCH_BOX]);
        // Hearth one cell north, box two cells south. Stand between them.
        let recs = [rec(0, 1, 0), rec(0, 3, 1)];
        let (x, _) = centre(0, 2);
        let (_, hz) = centre(0, 1);
        let (_, bz) = centre(0, 3);
        let me = (x, (hz + bz) * 0.5);

        let north = resolve(Aim::new(me.0, me.1, 0.0, -1.0), &recs, &defs, have, &[]);
        assert_eq!(north.verb, Verb::Hearth, "looking north");
        let south = resolve(Aim::new(me.0, me.1, 0.0, 1.0), &recs, &defs, have, &[]);
        assert_eq!(south.verb, Verb::Box, "looking south");
    }

    /// A thing behind you with nothing else around still resolves — off-aim
    /// only ever means losing to something that is not off-aim.
    #[test]
    fn a_lone_target_behind_you_still_resolves() {
        let (defs, have) = defs_with(&[ARCH_DOOR]);
        let recs = [rec(0, 0, 0)];
        let (cx, cz) = centre(0, 0);
        let p = resolve(Aim::new(cx, cz + 2.0, 0.0, 1.0), &recs, &defs, have, &[]);
        assert_eq!(p.verb, Verb::Door);
        assert!(!p.aimed, "it is behind us, so it is nearby and not aimed");
    }

    /// With an eye, a door is opened by looking at its doorway: one beside
    /// or behind you is not offered (operator, 2026-10-20).
    #[test]
    fn a_door_with_an_eye_is_picked_only_when_looked_at() {
        let (defs, have) = defs_with(&[ARCH_DOOR]);
        let mut door = rec(1, 1, 0);
        door.loc = sim_core::build::LOC_EDGE_ZLO;
        let span = |_: &DeployRec, _: u8| (0.0, 2.2);
        // Stood 1.5 m inside the cell, the doorway's middle ahead to the north.
        let (cx, _) = centre(1, 1);
        let z = BUILD_CELL_M + 1.5;
        let look = |dz: f32| {
            let mut aim = Aim::new(cx, z, 0.0, dz);
            aim.sight = Some(Sight {
                eye: [cx, 1.6, z],
                dir: [0.0, 0.0, dz],
                span: &span,
                reach: None,
                lying: None,
            });
            resolve(aim, &[door], &defs, have, &[])
        };
        assert_eq!(look(-1.0).verb, Verb::Door, "facing the doorway");
        assert_eq!(look(1.0).verb, Verb::None, "the doorway is behind us");
    }

    /// An open door is closed by looking at its swung leaf, not only at the
    /// empty doorway: walked through and turned round, the leaf is what the
    /// crosshair is on.
    #[test]
    fn an_open_door_is_picked_by_its_leaf() {
        let (defs, have) = defs_with(&[ARCH_DOOR]);
        let mut door = rec(1, 1, 0);
        door.loc = sim_core::build::LOC_EDGE_ZLO;
        let span = |_: &DeployRec, _: u8| (0.0, 2.2);
        // Inside the cell, east of the leaf, looking west along it: the
        // doorway strip is a metre to the north of this line.
        let (x, z) = (BUILD_CELL_M + 2.0, BUILD_CELL_M + 0.6);
        let look = |open: bool| {
            let mut d = door;
            d.open = open;
            let mut aim = Aim::new(x, z, -1.0, 0.0);
            aim.sight = Some(Sight {
                eye: [x, 1.6, z],
                dir: [-1.0, 0.0, 0.0],
                span: &span,
                reach: None,
                lying: None,
            });
            resolve(aim, &[d], &defs, have, &[])
        };
        assert_eq!(look(true).verb, Verb::Door, "the open leaf is aimed at");
        assert_eq!(look(false).verb, Verb::None, "shut, nothing is there");
    }

    /// Open double doors close on either leaf, from between the two.
    #[test]
    fn open_double_doors_are_picked_by_either_leaf() {
        let (defs, have) = defs_with(&[ARCH_DOUBLE_DOOR]);
        let span = |_: &DeployRec, _: u8| (0.0, 2.85);
        let (x, z) = (BUILD_CELL_M * 1.5, BUILD_CELL_M + 1.0);
        for dx in [-1.0, 1.0] {
            for open in [false, true] {
                let mut d = rec(1, 1, 0);
                d.loc = sim_core::build::LOC_EDGE_ZLO;
                d.open = open;
                let mut aim = Aim::new(x, z, dx, 0.0);
                aim.sight = Some(Sight {
                    eye: [x, 1.6, z],
                    dir: [dx, 0.0, 0.0],
                    span: &span,
                    reach: None,
                    lying: None,
                });
                let p = resolve(aim, &[d], &defs, have, &[]);
                assert_eq!(p.verb == Verb::Door, open, "looking {dx}, open {open}");
            }
        }
    }

    /// The `t > 0` guard: a hearth underfoot must not trump a box you are
    /// looking straight at.
    #[test]
    fn a_target_underfoot_does_not_trump_the_one_you_face() {
        let (defs, have) = defs_with(&[ARCH_HEARTH, ARCH_BOX]);
        let recs = [rec(0, 0, 0), rec(0, 1, 1)];
        let (cx, cz) = centre(0, 0);
        // Standing exactly on the hearth's centre, facing the box.
        let p = resolve(Aim::new(cx, cz, 0.0, 1.0), &recs, &defs, have, &[]);
        assert_eq!(p.verb, Verb::Box);
        assert!(p.aimed);
    }

    #[test]
    fn a_bag_resolves_by_world_position() {
        let (defs, have) = defs_with(&[ARCH_BAG]);
        let bag = WireBag {
            id: 77,
            qx: (2.0 / sim_core::movement::POS_XZ_Q) as i32,
            qy: 0,
            qz: 0,
            kind: 0,
        };
        let p = resolve(Aim::new(0.0, 0.0, 1.0, 0.0), &[], &defs, have, &[bag]);
        assert_eq!(p.verb, Verb::Bag);
        assert_eq!(p.handle, 77);
        assert!(p.aimed);
    }

    /// A bag is offered only inside the shard's loot reach, which is
    /// shorter than a station's: past it `E` would only be refused.
    #[test]
    fn a_bag_past_loot_reach_is_not_offered() {
        let (defs, have) = defs_with(&[ARCH_BAG]);
        let at = |m: f32| WireBag {
            id: 77,
            qx: (m / sim_core::movement::POS_XZ_Q) as i32,
            qy: 0,
            qz: 0,
            kind: 0,
        };
        let pick = |m: f32| resolve(Aim::new(0.0, 0.0, 1.0, 0.0), &[], &defs, have, &[at(m)]);
        assert_eq!(pick(LOOT_REACH_M - 0.1).verb, Verb::Bag);
        assert_eq!(pick(LOOT_REACH_M + 0.5).verb, Verb::None);
    }

    /// A body lying in front of a box: looking at the box opens the box,
    /// looking down at the body loots the body (#533, #540). The flat aim
    /// line runs through both, so before the eye's ray judged a bag the
    /// nearer body took every `E`.
    #[test]
    fn a_body_in_front_of_a_box_is_picked_only_when_looked_at() {
        let (defs, have) = defs_with(&[ARCH_BOX]);
        let boxed = [rec(1, 1, 0)];
        let (bx, bz) = centre(1, 1);
        let me = (bx, bz + 2.2);
        let body = WireBag {
            id: 9,
            qx: (bx / sim_core::movement::POS_XZ_Q) as i32,
            qy: 0,
            qz: ((bz + 1.1) / sim_core::movement::POS_XZ_Q) as i32,
            kind: protocol::event::BAG_KIND_BODY,
        };
        let span = |_: &DeployRec, _: u8| (0.0, 0.8);
        let look = |at: [f32; 3]| {
            let d = [at[0] - me.0, at[1] - 1.6, at[2] - me.1];
            let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            let mut aim = Aim::new(me.0, me.1, d[0], d[2]);
            aim.sight = Some(Sight {
                eye: [me.0, 1.6, me.1],
                dir: [d[0] / n, d[1] / n, d[2] / n],
                span: &span,
                reach: None,
                lying: None,
            });
            resolve(aim, &boxed, &defs, have, &[body])
        };
        assert_eq!(look([bx, 0.4, bz]).verb, Verb::Box, "looking at the box");
        let p = look([bx, 0.2, bz + 1.1]);
        assert_eq!((p.verb, p.handle), (Verb::Bag, 9), "looking at the body");
    }

    /// A killed animal's bag is its carcass (v84): the prompt names it.
    #[test]
    fn a_carcass_prompts_to_loot_the_animal() {
        let (defs, have) = defs_with(&[ARCH_BAG]);
        let at = |kind| WireBag {
            id: 5,
            qx: (2.0 / sim_core::movement::POS_XZ_Q) as i32,
            qy: 0,
            qz: 0,
            kind,
        };
        let prompt = |kind| {
            resolve(Aim::new(0.0, 0.0, 1.0, 0.0), &[], &defs, have, &[at(kind)])
                .prompt(&ItemCatalog::EMPTY)
        };
        assert_eq!(prompt(0), "[E] OPEN BACKPACK");
        assert_eq!(
            prompt(protocol::event::BAG_KIND_CRATE),
            "[E] OPEN SUPPLY CRATE"
        );
        assert_eq!(
            prompt(1 + sim_core::mob::MOB_PIG),
            "[E] LOOT PIG  ·  SWING A BLADE TO BUTCHER"
        );
        assert_eq!(
            prompt(1 + sim_core::mob::MOB_WOLF),
            "[E] LOOT WOLF  ·  SWING A BLADE TO BUTCHER"
        );
        // With the cut stamped (a blade in hand, the swing on this carcass)
        // the line names the button instead (§0ray 2).
        let mut stamped = resolve(
            Aim::new(0.0, 0.0, 1.0, 0.0),
            &[],
            &defs,
            have,
            &[at(1 + sim_core::mob::MOB_STAG)],
        );
        stamped.butcher = true;
        assert_eq!(
            stamped.prompt(&ItemCatalog::EMPTY),
            "[E] LOOT STAG  ·  [LMB] BUTCHER"
        );
    }

    /// Out past `BUILD_REACH_M` is the server's refusal, so the client does
    /// not offer it.
    #[test]
    fn reach_is_the_sims_reach() {
        let (defs, have) = defs_with(&[ARCH_BAG]);
        let just_past = REACH_M + 0.5;
        let bag = WireBag {
            id: 1,
            qx: (just_past / sim_core::movement::POS_XZ_Q) as i32,
            qy: 0,
            qz: 0,
            kind: 0,
        };
        let p = resolve(Aim::new(0.0, 0.0, 1.0, 0.0), &[], &defs, have, &[bag]);
        assert!(p.is_none());
    }

    /// A row the def table has not dripped yet is not a bag — it is unknown,
    /// and offering a verb on `INERT` would name a thing that is not there.
    #[test]
    fn an_undripped_row_offers_nothing() {
        let (defs, _) = defs_with(&[ARCH_BOX]);
        let recs = [rec(0, 0, 0)];
        let (cx, cz) = centre(0, 0);
        let p = resolve(Aim::new(cx, cz - 2.0, 0.0, 1.0), &recs, &defs, 0, &[]);
        assert!(p.is_none());
    }

    /// `box_key(0, 0, 0, 0)` is the reserved no-container handle and the sim
    /// refuses to place there. The pick must not offer one either.
    #[test]
    fn the_reserved_box_handle_is_never_offered() {
        let (defs, have) = defs_with(&[ARCH_BOX]);
        let recs = [rec(0, 0, 0)];
        assert_eq!(box_key(0, 0, 0, 0), 0);
        let (cx, cz) = centre(0, 0);
        let p = resolve(Aim::new(cx, cz - 1.0, 0.0, 1.0), &recs, &defs, have, &[]);
        assert!(p.is_none());
    }

    #[test]
    fn a_door_prompt_reports_the_state_the_wire_carries() {
        let mut p = Pick {
            verb: Verb::Door,
            ..Pick::default()
        };
        // Bare: nothing but the verb. A door nobody has secured has no
        // keypad to name and is not locked (lock v1).
        assert_eq!(p.prompt(&ItemCatalog::EMPTY), "[E] OPEN DOOR");
        p.open = true;
        assert_eq!(p.prompt(&ItemCatalog::EMPTY), "[E] CLOSE DOOR");
        // Bolted but not armed: the keypad exists, the door is not shut.
        // This is the state the two-bit prompt could not say, and the
        // reason `has_lock` is on the wire at all.
        p.has_lock = true;
        assert!(
            p.prompt(&ItemCatalog::EMPTY).contains("[L] KEYPAD"),
            "{}",
            p.prompt(&ItemCatalog::EMPTY)
        );
        assert!(
            !p.prompt(&ItemCatalog::EMPTY).contains("LOCKED"),
            "an unarmed lock is not a locked door: {}",
            p.prompt(&ItemCatalog::EMPTY)
        );
        // Armed: both.
        p.locked = true;
        assert!(
            p.prompt(&ItemCatalog::EMPTY).contains("LOCKED"),
            "{}",
            p.prompt(&ItemCatalog::EMPTY)
        );
        assert!(
            p.prompt(&ItemCatalog::EMPTY).contains("[L] KEYPAD"),
            "{}",
            p.prompt(&ItemCatalog::EMPTY)
        );
        // A key lock is a padlock: LOCKED, and no keypad to offer.
        p.keyed = true;
        assert_eq!(
            p.prompt(&ItemCatalog::EMPTY),
            "[E] CLOSE DOOR  ·  LOCKED  ·  [L] KEY LOCK"
        );
    }

    #[test]
    fn every_verb_has_a_prompt() {
        for verb in [Verb::Door, Verb::Bag, Verb::Box, Verb::Hearth] {
            let p = Pick {
                verb,
                ..Pick::default()
            };
            assert!(
                !p.prompt(&ItemCatalog::EMPTY).is_empty(),
                "{verb:?} has no prompt"
            );
            assert!(!verb.label().is_empty(), "{verb:?} has no label");
        }
    }

    /// A pick must be a function of its inputs alone — the prompt drawn on
    /// one frame and the verb run on the keypress cannot differ while the
    /// world stands still.
    #[test]
    fn the_pick_is_deterministic_under_a_tie() {
        let (defs, have) = defs_with(&[ARCH_BOX]);
        // Two boxes placed symmetrically about the aim ray.
        let recs = [rec(0, 2, 0), rec(2, 2, 0)];
        let (x0, _) = centre(0, 2);
        let (x1, _) = centre(2, 2);
        let (_, z) = centre(0, 0);
        let aim = Aim::new((x0 + x1) * 0.5, z, 0.0, 1.0);
        let first = resolve(aim, &recs, &defs, have, &[]);
        for _ in 0..8 {
            let again = resolve(aim, &recs, &defs, have, &[]);
            assert_eq!(first.handle, again.handle);
        }
    }
}

// ---------------------------------------------------------------------------
// The second resolver: what a SWING would hit.
//
// `E` above answers for deployables and bags. The left button answers for the
// scatter — a tree, an ore node, a bush, a barrel — and until this landed the
// crosshair named what `E` would do and never what a swing would hit, so the
// most common verb in the game was the one with no prompt.
//
// **It is the sim's own cast, not a port of it** (melee aim v1, 2026-09-05).
// The deleted `web/src/interact.js` had a `resolveSwing` that hand-mirrored
// the sim's planar scan, this file's first version ported that mirror from
// `gather::swing` and pinned four constants to keep the two in step, and the
// swing then became a ray along the look — yaw AND pitch, entering real
// volumes. Rather than mirror that, the prompt calls `melee::node_cast` on
// the client's own memo: one function on both sides of the wire, so nothing
// here can drift from the swing it invites. The only numbers this file still
// names are the two reaches, and both are imports.
//
// **One difference from the browser, and it is a simplification the native
// client earned.** `resolveSwing` skipped a cell that was `hidden || fellAt`,
// because three.js animated the fall over `FELL_TICKS + FELL_SINK_TICKS` (93
// ticks, 3.1 s) and a tree the sim had already taken still stood on screen —
// so reading `hidden` alone offered "CHOP TREE" over a stump-to-be and the
// swing whiffed. This client has no such window: `render::props::apply_fell`
// is driven directly off `harvested(key)` and swaps the mesh on the event, so
// the harvested set is the whole truth and there is no second state to test.

use sim_core::backpack::LOOT_REACH_M as OPEN_REACH_M;
use sim_core::collide::ColIndex;
use sim_core::gather::{POINT_BLANK_M2, REACH_M as SWING_REACH_M};
use sim_core::melee::{self, Ray};
use sim_core::movement::{quant_xz, quant_y, Body};
use sim_core::occupy::{Harvested, Occupants, SlotCache};
use sim_core::ranged::MM_PER_M;
// `scatter` itself is deliberately NOT imported: every read on this path goes
// through `Island::slot`, and `tests/ui.rs`'s call-site gate says so.
use sim_core::terrain::{Haven, Occupant, ScatterTable, Slot};

/// What a swing would land on, or `Occupant::None` for a whiff.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SwingPick {
    /// The terrain occupant ordinal — the same value `EV_SLOT_HARVESTED`
    /// names in field `b`, so the prompt and the event speak one vocabulary.
    pub occupant: u8,
    pub cx: u16,
    pub cz: u16,
    /// Planar squared distance from the feet to the picked slot's centre.
    /// Diagnostics for the gate and the `E` pick's own `d2`; nothing draws
    /// it, and it is not what decided the pick — the ray did.
    pub d2: f32,
    /// Where the picked slot stands, world metres — the scatter's own
    /// `Slot { x, y, z }`, carried out rather than re-derived.
    ///
    /// **Additive and cosmetic**: no verb reads it and the wire never sees
    /// it. It exists because `render::impact` needs a point to throw chips
    /// from, and the alternative — a second walk of the scatter from the
    /// cell key — is the two-copies-of-one-rule failure that
    /// `column_floor_y` was written to end. Zero when `occupant` is 0,
    /// which is the same "nothing picked" the other fields already say.
    pub x: f32,
    pub y: f32,
    pub z: f32,
    /// The slot's own scale, carried out for the same reason `x`/`y`/`z`
    /// are: `render::impact` places a burst on the occupant's collision
    /// skin, which is `occupant_volume` × this. Zero when nothing is picked.
    pub scale: f32,
    /// The swing lands on a felled tree's stump (`melee::OccupantHit::stump`),
    /// not a standing tree: `occupant` still says `Tree`, the prompt says
    /// STUMP.
    pub stump: bool,
    /// The species of the carcass this swing would butcher instead
    /// (`WireBag::species`), or `None` (§0ray 2). A carcass is not scatter,
    /// so `occupant` stays 0 beside it, and every reader that throws a
    /// node's chips (`render::impact`) or chases its weak spot stays quiet
    /// on a cut; the prompt reads it through [`SwingPick::label`].
    pub carcass: Option<u8>,
    /// That carcass's bag id (`WireBag::id`; a real bag is never 0), so the
    /// caller can tell whether the `E` pick is the same carcass
    /// ([`Pick::butcher`]). 0 with no carcass.
    pub bag: u32,
}

impl SwingPick {
    /// The noun the prompt names for this pick: a carcass's butchering, or
    /// [`swing_label`] for the scatter (`""` for a whiff).
    pub fn label(&self) -> &'static str {
        match self.carcass {
            Some(sim_core::mob::MOB_WOLF) => "BUTCHER WOLF",
            Some(sim_core::mob::MOB_STAG) => "BUTCHER STAG",
            Some(sim_core::mob::MOB_STRAY) => "BUTCHER STRAY",
            Some(sim_core::mob::MOB_CARRIER) => "BUTCHER CARRIER",
            Some(sim_core::mob::MOB_LURCHER) => "BUTCHER LURCHER",
            Some(sim_core::mob::MOB_WARDEN) => "BUTCHER WARDEN",
            Some(BODY_SPECIES) => "BUTCHER BODY",
            Some(_) => "BUTCHER PIG",
            None if self.stump => "CHOP STUMP",
            None => swing_label(self.occupant),
        }
    }
}

/// The noun the prompt names for a swing pick, or `""` for a whiff.
///
/// `[LMB]` rather than a verb name is the caller's job — these are the labels
/// only, and they name a KIND of thing (`CONTENT.md` owns item names).
pub fn swing_label(occupant: u8) -> &'static str {
    match occupant {
        o if o == Occupant::Tree as u8 => "CHOP TREE",
        o if o == Occupant::StoneNode as u8 => "MINE STONE",
        o if o == Occupant::MetalNode as u8 => "MINE METAL",
        o if o == Occupant::SulfurNode as u8 => "MINE SULFUR",
        // No bush: it is picked with `E` (`resolve_pick`), never swung at.
        o if o == Occupant::BarrelSlot as u8 => "SMASH BARREL",
        o if o == Occupant::OilBarrel as u8 => "SMASH OIL BARREL",
        o if o == Occupant::RoadSign as u8 => "SMASH ROAD SIGN",
        o if o == Occupant::Cactus as u8 => "CUT CACTUS",
        _ => "",
    }
}

/// Where the swing is taken from: the feet, and the look **as the wire
/// carries it**.
///
/// `yaw` and `pitch` are `InputFrame`'s own two fields — the 256-entry LUT
/// heading and the 128-level pitch byte — rather than a float direction,
/// because the sim resolves the swing from exactly those bytes and nothing
/// finer. A prompt computed from the unquantized camera would name a node
/// the quantized ray misses by a LUT step, which is the drift the
/// quantize-both-sides law exists for (`CLAUDE.md` §traps). `render/verbs.rs`
/// converts through the same `look::{yaw_u16, pitch_u8}` the frame does.
///
/// A struct rather than five scalars because the five are one fact.
#[derive(Clone, Copy, Debug)]
pub struct SwingAim {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub yaw: u16,
    pub pitch: u8,
    /// The stance the sim will swing from (`ClientCore::crouched`, v83):
    /// a crouched eye is `ranged::CROUCH_EYE_MM` over the feet.
    pub crouched: bool,
}

impl SwingAim {
    /// The sim's own ray for this aim, `reach_m` long: the stance's eye
    /// (`ranged::eye_mm`) over the feet, along the look — `melee::ray`,
    /// from a body quantized the way the server holds one.
    fn ray(&self, reach_m: f32) -> Ray {
        melee::ray(
            &self.body(),
            self.crouched,
            self.yaw,
            self.pitch,
            reach_m * MM_PER_M,
        )
    }

    /// The body this aim is cast from, quantized the way the server holds one.
    fn body(&self) -> Body {
        Body {
            qx: quant_xz(self.x),
            qy: quant_y(self.y),
            qz: quant_xz(self.z),
            ..Body::default()
        }
    }
}

/// The island the swing lands on, borrowed rather than copied.
///
/// `harvested` is a trait object for the reason `render::props::apply_fell`
/// takes `&dyn Fn`: the caller's harvest state is `ClientCore`'s in the game
/// and a fixture in the gate, and neither should force a generic through
/// every signature between here and the HUD.
///
/// This is `sim_core::occupy::Occupants` plus the seed, deliberately — the
/// sim bundles the identical four borrows for the identical scan, and
/// `ClientCore::island` hands both halves over in one call so the client's
/// crosshair and the client's predictor share one set of cache lines.
pub struct Island<'a> {
    pub seed: u64,
    pub table: &'a ScatterTable,
    pub haven: &'a Haven,
    pub harvested: &'a dyn Harvested,
    /// The card doors open now (`occupy::Occupants::doors`).
    pub doors: u32,
    /// **The memo, and the only door to `terrain::scatter` on this path.**
    /// A cold `scatter` costs ~60 `noise2` taps, a 3×3 window nine of them,
    /// and the crosshair resolves that window every frame — so the resolver
    /// reads through here and `tests/ui.rs`'s call-site gate refuses a
    /// direct call that would walk past it.
    pub cache: &'a mut SlotCache,
}

impl Island<'_> {
    /// The slot in cell (`cx`, `cz`), memoized.
    ///
    /// Identical bits to `terrain::scatter(seed, table, haven, cx, cz)` — the
    /// cache is a pure function's memo, so a hit and a miss return the same
    /// answer and eviction can only change how long it took
    /// (`occupy::SlotCache`'s own argument). `tests/ui.rs` proves that
    /// equality over a walk of the island rather than asserting it here.
    pub fn slot(&mut self, cx: i32, cz: i32) -> Slot {
        self.cache.slot(self.seed, self.table, self.haven, cx, cz)
    }

    /// The same four borrows as the sim's `Occupants`, so `melee`'s casts
    /// run over the client's memo exactly as they run over the server's.
    fn occupants(&mut self) -> Occupants<'_> {
        Occupants {
            doors: self.doors,
            table: self.table,
            haven: self.haven,
            harvested: self.harvested,
            cache: self.cache,
        }
    }
}

/// A cast's answer as the prompt carries it.
fn pick_of(at: SwingAim, cx: u16, cz: u16, s: Slot) -> SwingPick {
    let (dx, dz) = (s.x - at.x, s.z - at.z);
    SwingPick {
        occupant: s.occupant as u8,
        cx,
        cz,
        d2: dx * dx + dz * dz,
        x: s.x,
        y: s.y,
        z: s.z,
        scale: s.scale,
        ..SwingPick::default()
    }
}

/// [`pick_of`] for a swing's node hit, which may be a stump.
fn node_pick(at: SwingAim, hit: &melee::NodeHit) -> SwingPick {
    SwingPick {
        stump: hit.ni == sim_core::gather::STUMP_NODE,
        ..pick_of(at, hit.cx, hit.cz, hit.slot)
    }
}

/// What a swing from `at` would land on: **the sim's own cast**, over the
/// client's memo.
///
/// This is `sim_core::melee::node_cast` and not a mirror of it — the one
/// function, called on both sides of the wire, so the prompt and the swing
/// it invites cannot disagree about which node the ray enters first, how far
/// the arm reaches, or whether the eye's pitch carries the ray over a
/// knee-high node (it does: a level look at a stone node from a 1.6 m eye is
/// a whiff, and the prompt says so before the click). Until melee aim v1 this
/// was a 3×3 planar walk copied from `gather::swing`, and the two had to be
/// kept in step by a test that pinned four constants.
///
/// Allocates nothing and is **idempotent**: the caller may run it every frame
/// for the prompt and again on the click without the two disagreeing.
/// `island.cache` is written, but only with answers `terrain::scatter` would
/// have recomputed, so nothing observable moves.
pub fn resolve_swing(at: SwingAim, island: &mut Island<'_>) -> SwingPick {
    let ray = at.ray(SWING_REACH_M);
    let seed = island.seed;
    match melee::node_cast(seed, &mut island.occupants(), &ray) {
        Some(hit) => node_pick(at, &hit),
        None => SwingPick::default(),
    }
}

/// The built thing the crosshair is on: the first piece or solid deployable
/// the look ray meets within `reach_m`, by the sim's own world cast
/// (`melee::world_cast`, the walk a swing charges by) over this client's
/// collision index. `None` when air, ground or scenery comes first.
pub fn resolve_built(
    at: SwingAim,
    island: &mut Island<'_>,
    cols: &ColIndex,
    reach_m: f32,
) -> Option<sim_core::ranged::Struck> {
    let ray = at.ray(reach_m);
    let (seed, haven) = (island.seed, island.haven);
    melee::world_cast(seed, haven, cols, &mut island.occupants(), &ray).2
}

/// What else a swing can meet before the scatter, off this client's own
/// view: the snapshot's bodies and animals and the built world's collision
/// index — the stores `melee::cast` reads besides the nine cells.
pub struct Shadows<'a> {
    /// This client's own entity id: a swing never meets its own body
    /// (`melee::cast` skips the attacker the same way).
    pub own: u32,
    /// `ClientView::entities` — players and animals, split by the wire tag.
    pub entities: &'a [(u32, protocol::EntityState)],
    /// `ClientCore::pieces`' index: the walls, floors and doors this client
    /// predicts against, which is what `melee::world_cast` walks.
    pub cols: &'a ColIndex,
    /// `ClientCore::bags` — the standing bags, a killed animal's among them
    /// as its carcass (`WireBag::species`).
    pub bags: &'a [WireBag],
    /// The hand in use butchers ([`butchers_in_hand`]): only then does a
    /// carcass take the swing, as `Reaches::for_hand_butchering` arms it on
    /// the shard. A blunt swing passes through to whatever lies behind.
    pub butchers: bool,
}

/// The tools that cut a carcass, by the stem of the catalog's display name
/// (`hold::held`'s key) — `content/mobs.toml`'s `[butcher.yield_pct]` rows,
/// which this client does not load. The shard decides with
/// `MobContent::butcher_for`; the prompt decides here, and `tests/ui.rs`
/// holds the two sets equal through the real loader, so a new blade row goes
/// red there instead of being swung at a carcass the prompt calls a tree.
pub const BUTCHER_STEMS: [&str; 4] = [
    "stone_hatchet",
    "metal_hatchet",
    "stone_spear",
    "metal_spear",
];

/// Whether `stack` is a tool the shard butchers with ([`BUTCHER_STEMS`]).
/// An empty stack is a bare hand, which cuts nothing.
pub fn butchers(catalog: &ItemCatalog, stack: sim_core::gather::ItemStack) -> bool {
    if stack.count == 0 {
        return false;
    }
    core::str::from_utf8(catalog.name(stack.item as usize))
        .is_ok_and(|n| BUTCHER_STEMS.contains(&crate::ui::icons::stem(n).as_str()))
}

/// [`butchers`] on the selected hotbar slot — the stack the shard swings
/// (`combat::held_item`). `sel` is clamped for `hold::held_in_hand`'s reason.
pub fn butchers_in_hand(
    catalog: &ItemCatalog,
    inv: &[sim_core::gather::ItemStack],
    sel: u8,
) -> bool {
    !inv.is_empty() && butchers(catalog, inv[(sel as usize).min(inv.len() - 1)])
}

/// The island and its [`Shadows`] off one hold of the core: what
/// `render/verbs.rs` hands [`resolve_swing_shadowed`] every frame, built in
/// one place so `tests/ui.rs` can drive the same wiring — the predictor's
/// collision index (`ClientCore::pieces`), the snapshot's bodies and the
/// bag list — rather than a hand-assembled copy of it. `sel` is the hotbar
/// latch, read for [`butchers_in_hand`] before the core is lent out.
pub fn swing_island(
    core: &mut client_core::core::ClientCore,
    sel: u8,
) -> (Island<'_>, Shadows<'_>) {
    let own = core.player_id;
    let butchers = butchers_in_hand(&core.catalog, &core.inv, sel);
    let (seed, occ, cols, entities, bags) = core.swing_view();
    (
        Island {
            doors: occ.doors,
            seed,
            table: occ.table,
            haven: occ.haven,
            harvested: occ.harvested,
            cache: occ.cache,
        },
        Shadows {
            own,
            entities,
            cols,
            bags,
            butchers,
        },
    )
}

/// Each species' hit cylinder, `(body_r_cm, body_h_cm)`, in `mob::MOB_*`
/// order — `content/mobs.toml`'s, which this client does not load. The sim's
/// `melee::mob_cast` reads them off `MobDef`; the prompt reads them here, and
/// `tests/ui.rs` holds the two equal through the real loader, so a resized
/// stag goes red there instead of shadowing a tree at the wrong height.
pub const MOB_SWING_BODY_CM: [(u16, u16); sim_core::mob::MOB_KINDS] = [
    (55, 78),
    (60, 85),
    (55, 130),
    (60, 94),
    (55, 130),
    (62, 75),
    (93, 133),
];

/// What a swing from `at` would land on, with everything the sim's cast
/// weighs (§0ray 2): [`resolve_swing`]'s node, kept only if nothing nearer
/// along the same ray takes the blow first — or the carcass a butchering
/// hand would cut, when that is what it meets first.
///
/// `melee::cast` ranks a node against the nearest body, animal, carcass and
/// world stop by entry fraction, and the arm is spent on whichever comes
/// first — so a pig, a man or a wall standing in front of a tree eats the
/// swing while [`resolve_swing`] alone would still say CHOP TREE, and the
/// impact path would throw the tree's chips off a blow that landed in flesh.
/// This asks the same questions with the sim's own pieces: `node_cast`, the
/// body quadratic (`ranged::body_crossing`), the animal cylinder
/// (`melee::animal_entry`), the carcass lying down
/// (`melee::carcass_entry`), the world walk (`melee::world_cast`), and the
/// ranking itself (`melee::nearest`). A body, an animal or a wall that wins
/// is not named (a body already has its nametag and a wall its side line,
/// and a label for either would be a new verb nobody asked for), so the
/// prompt goes quiet rather than lying.
///
/// A carcass is the one other winner that IS named, because cutting it is
/// a verb the shard pays for: only a butchering hand ([`Shadows::butchers`])
/// meets one, and the pick then carries its species and bag, so the prompt
/// says BUTCHER where the shard will cut rather than CHOP TREE over it. A
/// blunt hand passes through it, as `melee::cast` lets it.
///
/// What it cannot see: the shard's rewound poses (the snapshot stands in
/// for them, so a body crossing the line can disagree for a frame). The ray
/// is `gather::REACH_M` long, which is every shipped melee row's longest
/// reach, so the world walk samples where the shard's does.
///
/// Allocates nothing; the world walk and the two loops run only when a node
/// or a carcass is in the ray, since nothing else is ever named.
pub fn resolve_swing_shadowed(
    at: SwingAim,
    island: &mut Island<'_>,
    shadows: &Shadows<'_>,
) -> SwingPick {
    let ray = at.ray(SWING_REACH_M);
    let (seed, haven) = (island.seed, island.haven);
    let mut occ = island.occupants();
    let node = melee::node_cast(seed, &mut occ, &ray);
    let carcass = if shadows.butchers {
        nearest_carcass(&ray, shadows)
    } else {
        None
    };
    if node.is_none() && carcass.is_none() {
        return SwingPick::default();
    }
    let world = melee::world_cast(seed, haven, shadows.cols, &mut occ, &ray);
    let entered = melee::Entered {
        node,
        body: nearest_body(&ray, shadows),
        mob: nearest_animal(&ray, shadows),
        carcass,
        world,
    };
    // Only the node's and the carcass's reaches decide anything here: a
    // body or a wall out of the hand's reach still ends the swing
    // (`melee::cast`'s whiff), so it shadows either way and its own reach is
    // never asked. A carcass's is the node's, as `for_hand_butchering` sets.
    let reach = SWING_REACH_M * MM_PER_M;
    let reaches = melee::Reaches {
        node: reach,
        carcass: if shadows.butchers { reach } else { 0.0 },
        ..melee::Reaches::default()
    };
    match melee::nearest(&entered, &ray, &reaches) {
        melee::Reached::Node(hit) => node_pick(at, &hit),
        melee::Reached::Carcass(c) => {
            let bag = shadows.bags[c.bag];
            SwingPick {
                carcass: bag.species(),
                bag: bag.id,
                ..SwingPick::default()
            }
        }
        _ => SwingPick::default(),
    }
}

/// The nearest carcass the ray enters, by `melee::carcass_cast`'s rule, over
/// the wire's bag list: a bag whose look is a species (`WireBag::species`)
/// with a hit volume, solved by `melee::carcass_entry`. `bag` is the index
/// in `shadows.bags`. A pack (a player's or a box's) is not meat.
fn nearest_carcass(ray: &Ray, shadows: &Shadows<'_>) -> Option<melee::CarcassHit> {
    let o = (ray.o.0 / MM_PER_M, ray.o.1 / MM_PER_M, ray.o.2 / MM_PER_M);
    let u = (ray.s.0 / MM_PER_M, ray.s.1 / MM_PER_M, ray.s.2 / MM_PER_M);
    let mut best: Option<melee::CarcassHit> = None;
    for (bag, b) in shadows.bags.iter().enumerate() {
        let Some((r_cm, h_cm)) = b.species().and_then(carcass_cm) else {
            continue;
        };
        let lying = Body {
            qx: b.qx,
            qy: b.qy,
            qz: b.qz,
            ..Body::default()
        };
        let Some(t) = melee::carcass_entry(o, u, r_cm, h_cm, &lying) else {
            continue;
        };
        if best.is_none_or(|c| t < c.t) {
            best = Some(melee::CarcassHit { bag, t });
        }
    }
    best
}

/// The nearest other living player the ray crosses, by
/// `ranged::nearest_body`'s rule (closest approach first), over the
/// snapshot. `slot` is the entity's index in `entities`; nothing reads it.
fn nearest_body(ray: &Ray, shadows: &Shadows<'_>) -> Option<sim_core::ranged::BodyHit> {
    let mut best: Option<sim_core::ranged::BodyHit> = None;
    for (i, &(id, e)) in shadows.entities.iter().enumerate() {
        if id == shadows.own || id & sim_core::limits::MOB_ID_TAG != 0 || e.dead {
            continue;
        }
        let pose = sim_core::rewind::RewindPose {
            id,
            qx: e.qx,
            qy: e.qy,
            qz: e.qz,
            crouched: e.crouched,
            lying: e.sleeping && !e.wounded,
            yaw: e.yaw,
        };
        let Some(hit) = sim_core::ranged::body_crossing(ray.o, ray.s, 1.0, i, pose) else {
            continue;
        };
        if best.is_none_or(|b| hit.t < b.t) {
            best = Some(hit);
        }
    }
    best
}

/// The nearest living animal the ray enters, by `melee::mob_cast`'s rule,
/// over the snapshot. The heli and the sentries ride the animal tag with no
/// hit volume, so their kinds (past `MOB_KINDS`) are skipped as the sim's
/// `MobDef::INERT` skips them.
fn nearest_animal(ray: &Ray, shadows: &Shadows<'_>) -> Option<melee::MobHit> {
    use sim_core::mob;
    let o = (ray.o.0 / MM_PER_M, ray.o.1 / MM_PER_M, ray.o.2 / MM_PER_M);
    let u = (ray.s.0 / MM_PER_M, ray.s.1 / MM_PER_M, ray.s.2 / MM_PER_M);
    let mut best: Option<melee::MobHit> = None;
    for &(id, e) in shadows.entities {
        if e.dead {
            continue;
        }
        let Some(slot) = mob::slot_of_id(id) else {
            continue;
        };
        let Some(&(r_cm, h_cm)) = MOB_SWING_BODY_CM.get(mob::kind_of(slot) as usize) else {
            continue;
        };
        let body = Body {
            qx: e.qx,
            qy: e.qy,
            qz: e.qz,
            ..Body::default()
        };
        let Some(t) = melee::animal_entry(o, u, r_cm, h_cm, &body, e.yaw) else {
            continue;
        };
        if best.is_none_or(|b| t < b.t) {
            best = Some(melee::MobHit { slot, t });
        }
    }
    best
}

/// Whether an occupant is something `E` OPENS.
///
/// The mirror of `swingable`, and its complement rather than a subset:
/// nothing on the island is both smashed and opened. A barrel is hit until
/// it bursts and pays into a bag on the ground; a crate is furniture with
/// a lid. That split is the sim's — `gather::target_index` claims the
/// barrel and `worldcont::table_of` claims these two — and this is those
/// two predicates read from the client side, never a third opinion.
fn openable(o: Occupant) -> bool {
    melee::openable(o)
}

/// What `E` would OPEN in the scatter, or `Occupant::None` for nothing.
///
/// Same cast, same memo, same eye as `resolve_swing` — a different predicate
/// and a different reach, because an open is priced at the arm every other
/// container uses (`backpack::LOOT_REACH_M`) and a swing at the shorter
/// `gather::REACH_M`. Sharing `melee::occupant_cast` rather than copying it
/// is the point: the two prompts must never disagree about where the eye is
/// or which way it looks, and two hand-written walks would eventually do
/// exactly that.
///
/// ⚠ **It is narrower than the verb it prompts for, and it always was.**
/// `worldcont::open` asks for planar proximity inside `LOOT_REACH_M`, the
/// same storey and a clear line (`reach.rs`) — no aim at any distance. This
/// asks the same storey and line, and the ray on top, so the prompt has been the
/// stricter of the two since it was a 30° cone, and a ray is stricter again:
/// a crate is 0.68 m across and 0.8 m tall, so from a 1.6 m eye it wants the
/// look dropped 44° at 1.5 m and 13° at 4 m. Whether stooping to open a
/// barrel reads as aiming or as fumbling is a frame question and it is
/// unanswered (`NOW.md` §0ray item 6); padding the cast is the fix if it
/// reads badly, and inventing the pad before anybody has looked would be
/// inventing a knob.
pub fn resolve_open(at: SwingAim, island: &mut Island<'_>, cols: &ColIndex) -> SwingPick {
    let ray = at.ray(OPEN_REACH_M);
    let seed = island.seed;
    let Some(hit) = melee::occupant_cast(seed, &mut island.occupants(), &ray, openable) else {
        return SwingPick::default();
    };
    // And the shard's hand (`worldcont::open`, `reach.rs`): the same storey
    // and a clear line, so `E` is not offered on a crate through stone.
    let body = at.body();
    let reached = sim_core::reach::clear_from(
        seed,
        island.haven,
        cols,
        island.doors,
        sim_core::reach::eye_of(&body, at.crouched),
        body.qy as f32 * sim_core::movement::POS_Y_Q,
        sim_core::reach::Target::unopened(&hit.slot),
    );
    if !reached {
        return SwingPick::default();
    }
    pick_of(at, hit.cx, hit.cz, hit.slot)
}

/// What `E` would PICK in the scatter — a standing berry bush or hemp — or
/// `Occupant::None` for nothing. A shrub is scenery and is never offered.
///
/// `melee::pick_cast` — [`resolve_open`]'s cast, taking the nearest
/// occupant only if a hand picks it — at the reach the sim checks
/// (`gather::PICK_REACH_M`, measured from the same eye to the same swing
/// volume), and in sight of the hand as the shard's `Command::Pick` asks
/// (`reach::clear_from` to the plant lying where it stands), so the prompt
/// never offers a pick the shard refuses.
pub fn resolve_pick(at: SwingAim, island: &mut Island<'_>, cols: &ColIndex) -> SwingPick {
    let ray = at.ray(sim_core::gather::PICK_REACH_M);
    let seed = island.seed;
    let Some(hit) = melee::pick_cast(seed, &mut island.occupants(), &ray) else {
        return SwingPick::default();
    };
    // The shard's hand: not through a wall.
    let body = at.body();
    let s = hit.slot;
    let reached = sim_core::reach::clear_from(
        seed,
        island.haven,
        cols,
        island.doors,
        sim_core::reach::eye_of(&body, at.crouched),
        body.qy as f32 * sim_core::movement::POS_Y_Q,
        sim_core::reach::Target::lying(
            seed,
            island.haven,
            cols,
            (quant_xz(s.x), quant_y(s.y), quant_xz(s.z)),
        ),
    );
    if !reached {
        return SwingPick::default();
    }
    pick_of(at, hit.cx, hit.cz, hit.slot)
}

/// The plant the eye's ray meets first within `reach`, by its pick cylinder
/// (`farm::pick_volume`, the sim's own reach volume): `(index into plants,
/// squared distance along the ray)`. A ray that starts inside a cylinder
/// meets it at once.
pub fn resolve_plant(
    plants: &[protocol::WirePlant],
    eye: (f32, f32, f32),
    dir: (f32, f32, f32),
    reach: f32,
) -> Option<(usize, f32)> {
    let mut best: Option<(usize, f32)> = None;
    for (i, p) in plants.iter().enumerate() {
        let (r, h) = sim_core::farm::pick_volume(p.look, p.stage);
        let (cx, cy, cz) = p.pos();
        // The span of `t` the ray is inside the circle, in xz.
        let (ox, oz) = (eye.0 - cx, eye.2 - cz);
        let a = dir.0 * dir.0 + dir.2 * dir.2;
        let b = 2.0 * (ox * dir.0 + oz * dir.2);
        let c = ox * ox + oz * oz - r * r;
        let (t0, t1) = if a < 1e-9 {
            if c > 0.0 {
                continue;
            }
            (f32::NEG_INFINITY, f32::INFINITY)
        } else {
            let disc = b * b - 4.0 * a * c;
            if disc < 0.0 {
                continue;
            }
            let q = disc.sqrt();
            ((-b - q) / (2.0 * a), (-b + q) / (2.0 * a))
        };
        // And inside the slab `cy ..= cy + h`.
        let (y0, y1) = if dir.1.abs() < 1e-9 {
            if eye.1 < cy || eye.1 > cy + h {
                continue;
            }
            (f32::NEG_INFINITY, f32::INFINITY)
        } else {
            let (ta, tb) = ((cy - eye.1) / dir.1, (cy + h - eye.1) / dir.1);
            (ta.min(tb), ta.max(tb))
        };
        let (enter, leave) = (t0.max(y0).max(0.0), t1.min(y1));
        if enter > leave || enter > reach {
            continue;
        }
        let d2 = enter * enter;
        if best.is_none_or(|(_, bd)| d2 < bd) {
            best = Some((i, d2));
        }
    }
    best
}

/// Fold a plant the eye's ray meets ([`resolve_plant`]) into the `E` pick.
/// `planter` is the plant's own planter off the mirror
/// (`ui::farm::planter_of`), `None` for a ground plant; `feet` is the
/// player's planar position, which every pick's `d2` is measured from.
///
/// The plant wins over the planter it stands in, and takes that planter's
/// address so `E` can still open it. Against anything else, the pick's own
/// law ([`resolve`]'s): the ray met the plant, so it is aimed at and beats
/// whatever is merely near; against something else aimed at, the nearer to
/// the feet wins. A plant in the next planter over is that planter's, so
/// it carries its own planter's address, never the aimed one's.
pub fn fold_plant(
    aimed: Pick,
    plant: Option<protocol::WirePlant>,
    planter: Option<&DeployRec>,
    feet: (f32, f32),
) -> Pick {
    let Some(rec) = plant else {
        return aimed;
    };
    let own = planter.map(|d| box_key(d.cx, d.cz, d.level, d.loc));
    let in_own = aimed.arch == sim_core::deploy::ARCH_PLANTER
        && aimed.handle != 0
        && own == Some(aimed.handle);
    let (px, _, pz) = rec.pos();
    let d2 = (px - feet.0) * (px - feet.0) + (pz - feet.1) * (pz - feet.1);
    if !(aimed.is_none() || in_own || !aimed.aimed || d2 < aimed.d2) {
        return aimed;
    }
    let mut out = Pick {
        verb: Verb::Plant,
        plant: rec,
        d2,
        aimed: true,
        ..Default::default()
    };
    if let Some(d) = planter {
        out.arch = sim_core::deploy::ARCH_PLANTER;
        out.handle = box_key(d.cx, d.cz, d.level, d.loc);
        (out.cx, out.cz, out.level, out.loc) = (d.cx, d.cz, d.level, d.loc);
    }
    out
}

// ---------------------------------------------------------------------------
// The weak spot.
//
// `EV_WEAK_MARK` has been decoded into `ClientCore::{mark_cell, mark8,
// mark_weak_hit}` for a long time and read by nothing, so the one mechanic in
// this game that rewards *where you stand* was invisible: the server was
// announcing a bearing every hit and the player had no way to learn it existed
// (`NOW.md` §0x item 6 — the reference's own `OnDispenserBonus`).
//
// **This mirrors `gather::swing`'s sector test and does not restate it.**
// `WEAK_COS` is imported, the bearing goes through the same 256-entry yaw LUT
// the sim uses, and the point-blank exemption is the sim's own — a hit inside
// `POINT_BLANK_M2` has no bearing to judge, so it never bonuses and the HUD
// must not promise that it will. The client cannot *decide* a weak hit (the
// server does, and says so in `mark_weak_hit`); what it can do is tell the
// player whether they are standing where the next one would land, which is
// the whole skill.

use sim_core::gather::{cell_key, NO_CELL, WEAK_COS};
use sim_core::yaw_dir;

/// Whether the player at `(px, pz)` stands in the announced weak sector of
/// the node at `(nx, nz)`.
///
/// `mark8` is the sector's heading over the sim's 256-entry LUT. The offset
/// is node→player, matching `gather::swing`'s `ox`/`oz`, so a mark of 0
/// (north) means *stand north of the node*.
pub fn in_weak_sector(px: f32, pz: f32, nx: f32, nz: f32, mark8: u8) -> bool {
    let ox = px - nx;
    let oz = pz - nz;
    let d2 = ox * ox + oz * oz;
    // Point blank has no bearing to judge. The sim exempts it, so this must
    // too — a prompt that lit up while standing inside the trunk would
    // promise a bonus the server refuses.
    if d2 <= POINT_BLANK_M2 {
        return false;
    }
    let (wx, wz) = yaw_dir((mark8 as u16) << 8);
    ox * wx + oz * wz > WEAK_COS * d2.sqrt()
}

/// Whether the announced mark belongs to the cell this swing would hit.
///
/// The chase is per-node and the server restarts it when the player switches
/// targets, so a mark for the tree behind you says nothing about the one in
/// front. `NO_CELL` is "no chase in progress" and is the state between the
/// first swing at a fresh node and the hit that announces its mark.
pub fn mark_is_for(mark_cell: u32, pick: &SwingPick) -> bool {
    mark_cell != NO_CELL && pick.occupant != 0 && mark_cell == cell_key(pick.cx, pick.cz)
}

/// A downed body is an aimed E target. A nearby loose stack is still the
/// fallback; it must not absorb the help gesture beside a dropped weapon.
pub fn resolve_assist(aim: SwingAim, own: u32, entities: &[(u32, protocol::EntityState)]) -> Pick {
    use sim_core::movement::{quant_xz, quant_y, Body};
    let body = Body {
        qx: quant_xz(aim.x),
        qy: quant_y(aim.y),
        qz: quant_xz(aim.z),
        ..Default::default()
    };
    let ray = sim_core::assist::ray(
        &body,
        &sim_core::input::InputFrame {
            yaw: aim.yaw,
            pitch: aim.pitch,
            ..Default::default()
        },
        aim.crouched,
    );
    let mut best = Pick::default();
    let mut distance = f32::MAX;
    for &(id, e) in entities {
        if id == own || !e.wounded || e.dead || e.sleeping {
            continue;
        }
        let target = Body {
            qx: e.qx,
            qy: e.qy,
            qz: e.qz,
            ..Default::default()
        };
        if let Some(t) = sim_core::assist::aimed(&ray, &target) {
            if t < distance || (t == distance && id < best.handle) {
                distance = t;
                best = Pick {
                    verb: Verb::Assist,
                    handle: id,
                    aimed: true,
                    d2: (t * sim_core::assist::ASSIST_REACH_M).powi(2),
                    ..Default::default()
                };
            }
        }
    }
    best
}

/// `E` with a syringe or a bandage in hand on a standing player
/// (`Verb::Heal`): the player [`resolve_give`] would name, `held` the heal
/// item in hand (`ClientCore::held_heal_slot`'s), `None` for anything else.
/// The prompt shows on a player at full health too: their hp is not this
/// client's to see, and the sim's `REFUSE_C_FULL` answers the press.
pub fn resolve_heal(
    aim: SwingAim,
    own: u32,
    entities: &[(u32, protocol::EntityState)],
    held: Option<u16>,
) -> Pick {
    let Some(item) = held else {
        return Pick::default();
    };
    match nearest_player(aim, own, entities) {
        Some((t, id)) => Pick {
            verb: Verb::Heal,
            handle: id,
            item,
            aimed: true,
            d2: (t * sim_core::assist::ASSIST_REACH_M).powi(2),
            ..Default::default()
        },
        None => Pick::default(),
    }
}

/// Fold a [`resolve_heal`] pick into `E`'s: it wins where nothing nearer is
/// aimed at, and never over a downed body — `E` on one is the help up or
/// the syringe's revive (`Verb::Assist`), whatever is in hand.
pub fn fold_heal(aimed: &mut Pick, heal: Pick) {
    if aimed.verb == Verb::Assist || heal.is_none() {
        return;
    }
    if !aimed.aimed || heal.d2 < aimed.d2 {
        *aimed = heal;
    }
}

/// The heal's line: who and with what. `who` is the player's label
/// (`ui::names`).
pub fn heal_prompt(catalog: &ItemCatalog, item: u16, who: &str) -> String {
    let item = crate::ui::craft::item_label(catalog, item).to_uppercase();
    format!("[E] HEAL {who} WITH {item}")
}

/// The line a player healed by another reads (`EventMsg::Healed`): who,
/// as every surface draws them (`ui::names::shown`, streamer-safe).
pub fn healed_by_line(core: &client_core::core::ClientCore, by: u32) -> String {
    format!("HEALED BY {}", crate::ui::names::shown(core, by))
}

/// The line a healer reads once their heal on another landed (the same
/// `EventMsg::Healed`, told to them): whom, named as every surface does.
pub fn healed_line(core: &client_core::core::ClientCore, to: u32) -> String {
    format!("HEALED {}", crate::ui::names::shown(core, to))
}

/// A sleeper is an aimed `E` target: the body the crosshair is on, lying
/// where the sim's lying capsule is (`ranged::body_crossing`), inside the
/// help-up ray's reach. The server proves the reach again every tick
/// (`World::body_loot_index`).
pub fn resolve_sleeper(aim: SwingAim, own: u32, entities: &[(u32, protocol::EntityState)]) -> Pick {
    let body = Body {
        qx: quant_xz(aim.x),
        qy: quant_y(aim.y),
        qz: quant_xz(aim.z),
        ..Default::default()
    };
    let ray = sim_core::assist::ray(
        &body,
        &sim_core::input::InputFrame {
            yaw: aim.yaw,
            pitch: aim.pitch,
            ..Default::default()
        },
        aim.crouched,
    );
    let mut best = Pick::default();
    let mut distance = f32::MAX;
    for (i, &(id, e)) in entities.iter().enumerate() {
        if id == own
            || !e.sleeping
            || e.wounded
            || e.dead
            || sim_core::mob::slot_of_id(id).is_some()
        {
            continue;
        }
        let pose = sim_core::rewind::RewindPose {
            id,
            qx: e.qx,
            qy: e.qy,
            qz: e.qz,
            crouched: false,
            lying: true,
            yaw: e.yaw,
        };
        let Some(hit) = sim_core::ranged::body_crossing(ray.o, ray.s, 1.0, i, pose) else {
            continue;
        };
        let t = hit.enter;
        if t < distance || (t == distance && id < best.handle) {
            distance = t;
            best = Pick {
                verb: Verb::Sleeper,
                handle: id,
                aimed: true,
                d2: (t * sim_core::assist::ASSIST_REACH_M).powi(2),
                ..Default::default()
            };
        }
    }
    best
}

/// What the give key would hand over this frame (`Command::Give`, `NOW.md`
/// §5d): the whole stack in the selected hotbar slot, to the standing player
/// the crosshair is on in hand reach.
///
/// **Its own key, never `E`.** `E` on a body already means help up, inject
/// and nothing else; a give on the same key would turn a press meant for a
/// door behind a friend into a weapon handed over. So it is `B`, held for
/// [`GIVE_HOLD_S`] (`GiveHold`), and the prompt names the item, the count
/// and the person before anything leaves the hand.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GivePick {
    pub target: u32,
    pub slot: u8,
    pub item: u16,
    pub count: u16,
}

/// How long the give key is held before the stack goes, seconds. Long
/// enough that a tap or a brush of the key never gives, short enough that a
/// deliberate hand-over is not a wait.
pub const GIVE_HOLD_S: f64 = 0.5;

/// The give key's target: the nearest standing, awake player (not down, not
/// dead, not a sleeper, not an animal, not you) whose body the aim enters
/// inside hand reach — the syringe's ray and reach (`sim_core::assist`), so
/// the prompt is offered exactly where the sim's `reaches_body` would pass
/// on open ground. `held` is the selected slot and its stack; an empty hand
/// gives nothing.
pub fn resolve_give(
    aim: SwingAim,
    own: u32,
    entities: &[(u32, protocol::EntityState)],
    held: (u8, sim_core::gather::ItemStack),
) -> Option<GivePick> {
    let (slot, stack) = held;
    if stack.count == 0 {
        return None;
    }
    resolve_player(aim, own, entities).map(|target| GivePick {
        target,
        slot,
        item: stack.item,
        count: stack.count,
    })
}

/// The invite key's target (`N`, wire v108): the standing player the give
/// key would name, if they are not already on your team and your team can
/// take them — you lead it, or have none, and it is not full. Rust's
/// look-and-press invite; the shard checks the reach again (`team.rs`).
pub fn resolve_invite(
    aim: SwingAim,
    own: u32,
    entities: &[(u32, protocol::EntityState)],
    team: &protocol::TeamView,
) -> Option<u32> {
    let mine =
        team.count == 0 || (team.leader == own && (team.count as usize) < protocol::TEAM_MAX);
    if !mine {
        return None;
    }
    resolve_player(aim, own, entities).filter(|&id| !team.has(id))
}

/// The nearest standing, awake player (not down, not dead, not a sleeper,
/// not an animal, not you) whose body the aim enters inside hand reach.
fn resolve_player(
    aim: SwingAim,
    own: u32,
    entities: &[(u32, protocol::EntityState)],
) -> Option<u32> {
    nearest_player(aim, own, entities).map(|(_, target)| target)
}

/// [`resolve_player`] with how far along the hand's reach the aim enters
/// the body (`assist::aimed`'s fraction), for folding against other picks.
fn nearest_player(
    aim: SwingAim,
    own: u32,
    entities: &[(u32, protocol::EntityState)],
) -> Option<(f32, u32)> {
    let body = Body {
        qx: quant_xz(aim.x),
        qy: quant_y(aim.y),
        qz: quant_xz(aim.z),
        ..Default::default()
    };
    let ray = sim_core::assist::ray(
        &body,
        &sim_core::input::InputFrame {
            yaw: aim.yaw,
            pitch: aim.pitch,
            ..Default::default()
        },
        aim.crouched,
    );
    let mut best: Option<(f32, u32)> = None;
    for &(id, e) in entities {
        if id == own || e.wounded || e.dead || e.sleeping || sim_core::mob::slot_of_id(id).is_some()
        {
            continue;
        }
        let target = Body {
            qx: e.qx,
            qy: e.qy,
            qz: e.qz,
            ..Default::default()
        };
        if let Some(t) = sim_core::assist::aimed(&ray, &target) {
            // Identity breaks an exact tie, `resolve_assist`'s rule.
            if best.is_none_or(|(d, b)| t < d || (t == d && id < b)) {
                best = Some((t, id));
            }
        }
    }
    best
}

/// The give key's line: what, how many and to whom, and while the key is
/// held, how long is left. `who` is the receiver's label (`ui::names`).
pub fn give_prompt(
    pick: &GivePick,
    catalog: &ItemCatalog,
    who: &str,
    left_s: Option<f64>,
) -> String {
    let item = crate::ui::craft::item_label(catalog, pick.item).to_uppercase();
    match left_s {
        Some(s) => format!(
            "GIVING {item} ×{} TO {who} · {s:.1} s · HOLD [B]",
            pick.count
        ),
        None => format!("HOLD [B] GIVE {item} ×{} TO {who}", pick.count),
    }
}

/// The hold on the give key. A hold starts only on the key's **press** with
/// a give aimed, and it gives only if that same pick — same person, same
/// slot, same item, same count — is still aimed when [`GIVE_HOLD_S`] runs
/// out. Anything else cancels it until the key comes up and goes down
/// again: holding `B` and sweeping the crosshair across a friend gives
/// nothing, and one hold gives once.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GiveHold {
    on: Option<(GivePick, f64)>,
}

impl GiveHold {
    /// One frame. `pressed` is the key's down edge, `down` whether it is
    /// held, `pick` this frame's [`resolve_give`]. Returns the pick to send,
    /// on the one frame the hold completes.
    pub fn step(
        &mut self,
        pressed: bool,
        down: bool,
        pick: Option<GivePick>,
        now: f64,
    ) -> Option<GivePick> {
        if !down {
            self.on = None;
            return None;
        }
        if pressed {
            self.on = pick.map(|p| (p, now));
            return None;
        }
        let (on, t0) = self.on?;
        if pick != Some(on) {
            self.on = None;
            return None;
        }
        if now - t0 >= GIVE_HOLD_S {
            self.on = None;
            return Some(on);
        }
        None
    }

    /// Seconds left on the hold under way, if one is.
    pub fn left(&self, now: f64) -> Option<f64> {
        self.on.map(|(_, t0)| (GIVE_HOLD_S - (now - t0)).max(0.0))
    }

    /// Drop the hold without giving (a panel took the keys, the body went
    /// down).
    pub fn cancel(&mut self) {
        self.on = None;
    }
}

/// A nametag's target: the player id, the eye the aim leaves from, and
/// their head.
pub type NametagHit = (u32, (f32, f32, f32), (f32, f32, f32));

/// The player a nametag belongs to: the nearest one whose capsule the aim
/// ray enters within `ui::names::NAMETAG_REACH_M` (aim-only, `DECISIONS.md`),
/// skipping yourself, the dead, animals and anyone the shard has neither
/// tagged nor marked as an agent (a guest agent is named; a guest is not).
/// A sleeper is aimed at where it lies, its capsule along the ground
/// (`ranged::body_crossing`), as a swing and the loot prompt aim at it.
/// Returns the id, the eye the ray leaves from and the head it reaches —
/// the two ends a caller checks for a clear line before drawing a name.
pub fn resolve_nametag(
    aim: SwingAim,
    own: u32,
    entities: &[(u32, protocol::EntityState)],
    tagged: impl Fn(u32) -> bool,
) -> Option<NametagHit> {
    use sim_core::movement::POS_Y_Q;
    let ray = aim.ray(super::names::NAMETAG_REACH_M);
    let mut best: Option<(f32, u32, (f32, f32, f32))> = None;
    for &(id, e) in entities {
        if id == own || e.dead || id & sim_core::limits::MOB_ID_TAG != 0 || !tagged(id) {
            continue;
        }
        let lying = e.sleeping && !e.wounded;
        let t = if lying {
            let pose = sim_core::rewind::RewindPose {
                id,
                qx: e.qx,
                qy: e.qy,
                qz: e.qz,
                crouched: false,
                lying: true,
                yaw: e.yaw,
            };
            sim_core::ranged::body_crossing(ray.o, ray.s, 1.0, 0, pose).map(|h| h.enter)
        } else {
            let target = Body {
                qx: e.qx,
                qy: e.qy,
                qz: e.qz,
                ..Default::default()
            };
            sim_core::assist::aimed(&ray, &target)
        };
        let Some(t) = t else {
            continue;
        };
        if best.is_none_or(|(bt, bid, _)| t < bt || (t == bt && id < bid)) {
            // The clear line runs to the head, or to the top of a body
            // lying on the ground.
            let up = if lying {
                sim_core::collide::LIE_R_M * 2.0
            } else {
                sim_core::collide::CAPSULE_HEIGHT_M * 0.9
            };
            let head = (
                e.qx as f32 * POS_XZ_Q,
                e.qy as f32 * POS_Y_Q + up,
                e.qz as f32 * POS_XZ_Q,
            );
            best = Some((t, id, head));
        }
    }
    best.map(|(_, id, head)| (id, ray.at_m(0.0), head))
}

#[cfg(test)]
mod assist_tests {
    use super::*;
    use sim_core::movement::{quant_xz, quant_y};

    /// The pitch byte nearest the look from `(0, 1.6)` at `(run, rise)`.
    fn pitch_toward(run: f32, rise: f32) -> u8 {
        let len = (run * run + rise * rise).sqrt();
        (0..=255u8)
            .max_by(|&a, &b| {
                let dot = |p: u8| {
                    let (c, s) = sim_core::pitch_dir(p);
                    (c * run + s * rise) / len
                };
                dot(a).total_cmp(&dot(b))
            })
            .unwrap()
    }

    /// A sleeper lying crosswise, aimed at its head end on the ground: the
    /// standing cylinder over its feet is 0.7 m to the side, so the name
    /// only shows if the tag aims at the body where it lies.
    #[test]
    fn a_sleeper_is_named_where_it_lies() {
        let run = 2.5;
        let aim = SwingAim {
            x: 10.0,
            y: 0.0,
            z: 10.0,
            yaw: 0,
            pitch: pitch_toward(run, sim_core::collide::LIE_R_M - 1.6),
            crouched: false,
        };
        // Facing +X, so the head lies toward -X, under the aim at x = 10.
        let sleeper = protocol::EntityState {
            qx: quant_xz(10.7),
            qy: quant_y(0.0),
            qz: quant_xz(10.0 + run),
            yaw: 16384,
            sleeping: true,
            ..Default::default()
        };
        let named = resolve_nametag(aim, 1, &[(2, sleeper)], |_| true);
        assert_eq!(named.map(|(id, _, _)| id), Some(2));
        let awake = protocol::EntityState {
            sleeping: false,
            ..sleeper
        };
        assert!(
            resolve_nametag(aim, 1, &[(2, awake)], |_| true).is_none(),
            "a standing body 0.7 m off the aim is not aimed at"
        );
    }

    #[test]
    fn hand_help_requires_aim_and_live_wounded_presence() {
        let aim = SwingAim {
            x: 10.0,
            y: 0.0,
            z: 10.0,
            yaw: 0,
            pitch: 128,
            crouched: false,
        };
        let target = protocol::EntityState {
            qx: quant_xz(10.0),
            qy: quant_y(0.0),
            qz: quant_xz(11.5),
            wounded: true,
            ..Default::default()
        };
        let pick = resolve_assist(aim, 1, &[(2, target)]);
        assert_eq!(pick.verb, Verb::Assist);
        assert_eq!(pick.handle, 2);
        assert!(pick.aimed);
        assert!(pick.prompt(&ItemCatalog::EMPTY).contains("HOLD [E]"));
        assert!(resolve_assist(aim, 2, &[(2, target)]).is_none());
        for absent in [
            protocol::EntityState {
                wounded: false,
                ..target
            },
            protocol::EntityState {
                dead: true,
                ..target
            },
            protocol::EntityState {
                sleeping: true,
                ..target
            },
            protocol::EntityState {
                qz: quant_xz(14.0),
                ..target
            },
        ] {
            assert!(resolve_assist(aim, 1, &[(2, absent)]).is_none());
        }
        assert!(resolve_assist(SwingAim { yaw: 32768, ..aim }, 1, &[(2, target)]).is_none());
        // Identity breaks an exact geometric tie, independent of arrival order.
        assert_eq!(
            resolve_assist(aim, 1, &[(3, target), (2, target)]).handle,
            2
        );
    }

    #[test]
    fn heal_needs_a_heal_item_in_hand_and_never_takes_a_downed_body() {
        let aim = SwingAim {
            x: 10.0,
            y: 0.0,
            z: 10.0,
            yaw: 0,
            pitch: 128,
            crouched: false,
        };
        let friend = protocol::EntityState {
            qx: quant_xz(10.0),
            qy: quant_y(0.0),
            qz: quant_xz(11.5),
            ..Default::default()
        };
        const BANDAGE: u16 = 7;
        let pick = resolve_heal(aim, 1, &[(2, friend)], Some(BANDAGE));
        assert_eq!(pick.verb, Verb::Heal);
        assert_eq!((pick.handle, pick.item), (2, BANDAGE));
        assert!(pick.aimed);
        assert!(heal_prompt(&ItemCatalog::EMPTY, BANDAGE, "ANNA").starts_with("[E] HEAL ANNA"));
        assert!(pick
            .prompt(&ItemCatalog::EMPTY)
            .starts_with("[E] HEAL PLAYER"));
        assert!(
            resolve_heal(aim, 1, &[(2, friend)], None).is_none(),
            "no heal item in hand"
        );
        assert!(resolve_heal(aim, 2, &[(2, friend)], Some(BANDAGE)).is_none());
        let animal = sim_core::mob::mob_id(3);
        assert!(resolve_heal(aim, 1, &[(animal, friend)], Some(BANDAGE)).is_none());
        for absent in [
            protocol::EntityState {
                dead: true,
                ..friend
            },
            protocol::EntityState {
                sleeping: true,
                ..friend
            },
            protocol::EntityState {
                qz: quant_xz(14.0),
                ..friend
            },
        ] {
            assert!(resolve_heal(aim, 1, &[(2, absent)], Some(BANDAGE)).is_none());
        }

        // A downed body is the help up's, a syringe in hand or not.
        let down = protocol::EntityState {
            wounded: true,
            ..friend
        };
        assert!(resolve_heal(aim, 1, &[(2, down)], Some(BANDAGE)).is_none());
        let mut e = resolve_assist(aim, 1, &[(2, down)]);
        fold_heal(&mut e, resolve_heal(aim, 1, &[(2, down)], Some(BANDAGE)));
        assert_eq!(e.verb, Verb::Assist);
        // ...and stays it with a standing player beside it in the aim.
        let mut e = resolve_assist(aim, 1, &[(2, down), (3, friend)]);
        fold_heal(
            &mut e,
            resolve_heal(aim, 1, &[(2, down), (3, friend)], Some(BANDAGE)),
        );
        assert_eq!((e.verb, e.handle), (Verb::Assist, 2));
        // With no body down, the standing one is the pick.
        let mut e = Pick::default();
        fold_heal(&mut e, resolve_heal(aim, 1, &[(3, friend)], Some(BANDAGE)));
        assert_eq!((e.verb, e.handle), (Verb::Heal, 3));
    }

    /// A heal by another player, off the wire, is the healed player's
    /// "HEALED BY" line, naming the healer as every surface does: by
    /// their tag once it has landed, by id before.
    #[test]
    fn a_heal_from_another_player_reads_healed_by_their_name() {
        use client_core::core::ClientCore;
        const HEALER: u32 = 259;
        const SYRINGE: u16 = 40;
        let mut core = Box::new(ClientCore::new(42, 1, 0));
        let mut buf = [0u8; protocol::MAX_EVENT_MSG_BYTES];
        let len = protocol::encode_event_healed(HEALER, 1, SYRINGE, &mut buf).unwrap();
        core.on_stream(&buf[..len]).expect("the heal applies");
        assert_eq!(core.pop_healed_by(), Some((HEALER, SYRINGE)));
        assert_eq!(core.pop_healed_by(), None, "one heal, one line");
        assert_eq!(core.pop_heal_given(), None, "the healed is not the healer");
        assert_eq!(healed_by_line(&core, HEALER), "HEALED BY #259");

        let address =
            protocol::Address::from_hex(b"0x7e5f4552091a69125d5dfcb7b8c2659029395bdf").unwrap();
        let name = protocol::Name::new("Quillon").unwrap();
        let guild = protocol::Guild::NONE;
        let len = protocol::encode_event_tag(HEALER, &address, &name, 0, &guild, &mut buf).unwrap();
        core.on_stream(&buf[..len]).expect("the tag applies");
        assert_eq!(healed_by_line(&core, HEALER), "HEALED BY Quillon");
    }

    /// The same heal told to the healer is their "HEALED" line, naming
    /// whom they healed; a heal between two others is neither line.
    #[test]
    fn a_heal_on_another_player_reads_healed_their_name() {
        use client_core::core::ClientCore;
        const ME: u32 = 1;
        const HURT: u32 = 260;
        const BANDAGE: u16 = 41;
        let mut core = Box::new(ClientCore::new(42, ME, 0));
        let mut buf = [0u8; protocol::MAX_EVENT_MSG_BYTES];
        let len = protocol::encode_event_healed(ME, HURT, BANDAGE, &mut buf).unwrap();
        core.on_stream(&buf[..len]).expect("the heal applies");
        assert_eq!(core.pop_heal_given(), Some((HURT, BANDAGE)));
        assert_eq!(core.pop_heal_given(), None, "one heal, one line");
        assert_eq!(core.pop_healed_by(), None, "the healer was not healed");
        assert_eq!(healed_line(&core, HURT), "HEALED #260");

        let len = protocol::encode_event_healed(HURT, 261, BANDAGE, &mut buf).unwrap();
        core.on_stream(&buf[..len]).expect("a stray heal applies");
        assert_eq!(core.pop_heal_given(), None);
        assert_eq!(core.pop_healed_by(), None);
    }

    #[test]
    fn a_give_needs_a_held_stack_and_an_aimed_standing_player() {
        use sim_core::gather::ItemStack;
        let aim = SwingAim {
            x: 10.0,
            y: 0.0,
            z: 10.0,
            yaw: 0,
            pitch: 128,
            crouched: false,
        };
        let friend = protocol::EntityState {
            qx: quant_xz(10.0),
            qy: quant_y(0.0),
            qz: quant_xz(11.5),
            ..Default::default()
        };
        let held = (
            2,
            ItemStack {
                item: 9,
                count: 40,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            },
        );
        assert_eq!(
            resolve_give(aim, 1, &[(2, friend)], held),
            Some(GivePick {
                target: 2,
                slot: 2,
                item: 9,
                count: 40
            })
        );
        assert_eq!(
            resolve_give(aim, 1, &[(2, friend)], (2, ItemStack::default())),
            None,
            "an empty hand gives nothing"
        );
        assert_eq!(resolve_give(aim, 2, &[(2, friend)], held), None, "yourself");
        let animal = sim_core::mob::mob_id(3);
        assert_eq!(resolve_give(aim, 1, &[(animal, friend)], held), None);
        for absent in [
            protocol::EntityState {
                wounded: true,
                ..friend
            },
            protocol::EntityState {
                dead: true,
                ..friend
            },
            protocol::EntityState {
                sleeping: true,
                ..friend
            },
            protocol::EntityState {
                qz: quant_xz(14.0),
                ..friend
            },
        ] {
            assert_eq!(resolve_give(aim, 1, &[(2, absent)], held), None);
        }
        assert_eq!(
            resolve_give(SwingAim { yaw: 32768, ..aim }, 1, &[(2, friend)], held),
            None,
            "not aimed at"
        );
        let p = resolve_give(aim, 1, &[(3, friend), (2, friend)], held).unwrap();
        assert_eq!(p.target, 2, "identity breaks a dead tie");
        let line = give_prompt(&p, &ItemCatalog::EMPTY, "ANNA", None);
        assert!(line.contains("[B]") && line.contains("×40") && line.contains("ANNA"));
    }

    #[test]
    fn a_give_takes_a_held_press_on_one_unchanged_pick() {
        let p = GivePick {
            target: 2,
            slot: 0,
            item: 9,
            count: 4,
        };
        let other = GivePick { target: 3, ..p };
        // A full hold from the press gives once, then nothing more until
        // the key comes up and goes down again.
        let mut h = GiveHold::default();
        assert_eq!(h.step(true, true, Some(p), 0.0), None);
        assert_eq!(h.step(false, true, Some(p), 0.3), None);
        assert!(h.left(0.3).is_some_and(|s| (s - 0.2).abs() < 1e-9));
        assert_eq!(h.step(false, true, Some(p), GIVE_HOLD_S), Some(p));
        assert_eq!(
            h.step(false, true, Some(p), 5.0),
            None,
            "one hold, one give"
        );
        assert_eq!(h.left(5.0), None);
        // A tap gives nothing.
        let mut h = GiveHold::default();
        h.step(true, true, Some(p), 0.0);
        assert_eq!(h.step(false, false, Some(p), 0.1), None);
        assert_eq!(h.step(false, true, Some(p), 1.0), None);
        // Holding the key and sweeping onto somebody gives nothing.
        let mut h = GiveHold::default();
        h.step(true, true, None, 0.0);
        assert_eq!(h.step(false, true, Some(p), 1.0), None);
        // A pick that changes mid-hold cancels it, even if it changes back.
        let mut h = GiveHold::default();
        h.step(true, true, Some(p), 0.0);
        assert_eq!(h.step(false, true, Some(other), 0.2), None);
        assert_eq!(h.step(false, true, Some(p), 1.0), None);
        // So does a stack that changed under the hold.
        let mut h = GiveHold::default();
        h.step(true, true, Some(p), 0.0);
        let more = GivePick { count: 5, ..p };
        assert_eq!(h.step(false, true, Some(more), 1.0), None);
    }
}

#[cfg(test)]
mod plant_tests {
    use super::*;
    use protocol::WirePlant;
    use sim_core::farm::{LOOK_CORN, STAGE_DYING, STAGE_MATURE, STAGE_RIPE, STAGE_SAPLING};
    use sim_core::movement::{quant_xz, quant_y};

    fn corn(stage: u8, x: f32, y: f32, z: f32) -> WirePlant {
        WirePlant {
            id: 7,
            look: LOOK_CORN,
            stage,
            spot: 1,
            genes: 0,
            band: 8,
            dry: false,
            qx: quant_xz(x),
            qy: quant_y(y),
            qz: quant_xz(z),
        }
    }

    /// A planter body picked at 1 m, the ray from 1.6 m up looking along +z
    /// and a little down.
    fn planter_pick() -> Pick {
        Pick {
            verb: Verb::Planter,
            arch: sim_core::deploy::ARCH_PLANTER,
            handle: box_key(3, 4, 0, 0),
            cx: 3,
            cz: 4,
            d2: 1.0,
            aimed: true,
            ..Default::default()
        }
    }

    /// The planter record [`planter_pick`] picked.
    fn bed(cx: u16) -> DeployRec {
        DeployRec {
            cx,
            cz: 4,
            ..DeployRec::default()
        }
    }

    #[test]
    fn a_plant_on_the_ray_beats_its_planter_and_one_beside_it_does_not() {
        let eye = (100.0, 11.6, 100.0);
        let n = (0.0f32, -0.3f32, 1.0f32);
        let l = (n.0 * n.0 + n.1 * n.1 + n.2 * n.2).sqrt();
        let dir = (n.0 / l, n.1 / l, n.2 / l);
        // On the ray, 1.5 m out: the ray is at 11.15 m there, inside a
        // 0.63 m sapling standing on 10.8 m soil.
        let on = corn(STAGE_SAPLING, 100.0, 10.8, 101.5);
        let hit = resolve_plant(&[on], eye, dir, sim_core::gather::PICK_REACH_M);
        let (i, _) = hit.expect("the ray crosses the plant");
        assert_eq!(i, 0);
        let feet = (eye.0, eye.2);
        let p = fold_plant(planter_pick(), Some(on), Some(&bed(3)), feet);
        assert_eq!(
            p.verb,
            Verb::Plant,
            "the plant beats the planter it stands in"
        );
        assert_eq!(
            p.handle,
            box_key(3, 4, 0, 0),
            "and keeps the planter's address"
        );
        assert_eq!((p.cx, p.cz), (3, 4));
        // In the next planter over: that planter's address, not the
        // aimed one's, when it is the nearer of the two to the feet...
        let far = Pick {
            d2: 4.0,
            ..planter_pick()
        };
        let p = fold_plant(far, Some(on), Some(&bed(5)), feet);
        assert_eq!((p.verb, p.handle), (Verb::Plant, box_key(5, 4, 0, 0)));
        // ...and an aimed planter nearer to the feet keeps the pick.
        let near = Pick {
            d2: 0.5,
            ..planter_pick()
        };
        assert_eq!(
            fold_plant(near, Some(on), Some(&bed(5)), feet).verb,
            Verb::Planter
        );
        // Merely near, it loses to a plant the ray meets, however far.
        let nearby = Pick {
            aimed: false,
            ..near
        };
        assert_eq!(
            fold_plant(nearby, Some(on), Some(&bed(5)), feet).verb,
            Verb::Plant
        );
        // 0.4 m beside the ray: outside a 0.3 m pick cylinder.
        let beside = corn(STAGE_SAPLING, 100.4, 10.8, 101.5);
        assert!(resolve_plant(&[beside], eye, dir, sim_core::gather::PICK_REACH_M).is_none());
        assert_eq!(
            fold_plant(planter_pick(), None, None, feet).verb,
            Verb::Planter,
            "no plant leaves the planter's pick alone"
        );
        // Past reach: nothing.
        let far = corn(STAGE_SAPLING, 100.0, 10.8, 104.0);
        assert!(resolve_plant(&[far], eye, dir, sim_core::gather::PICK_REACH_M).is_none());
    }

    #[test]
    fn a_water_catcher_says_open() {
        let p = Pick {
            verb: Verb::Catcher,
            arch: sim_core::deploy::ARCH_CATCHER,
            handle: 0x0102_0304,
            ..Default::default()
        };
        assert_eq!(p.prompt(&ItemCatalog::EMPTY), "[E] OPEN WATER CATCHER");
    }

    #[test]
    fn a_crop_says_what_e_does_to_it() {
        let at = |stage: u8, water: bool| Pick {
            plant: corn(stage, 0.0, 0.0, 0.0),
            water_in_hand: water,
            ..fold_plant(
                planter_pick(),
                Some(corn(stage, 0.0, 0.0, 0.0)),
                Some(&bed(3)),
                (0.0, 0.0),
            )
        };
        let cat = ItemCatalog::EMPTY;
        assert_eq!(at(STAGE_RIPE, false).prompt(&cat), "[E] PICK CORN");
        assert_eq!(at(STAGE_DYING, false).prompt(&cat), "[E] CLEAR DEAD CORN");
        assert_eq!(
            at(STAGE_SAPLING, true).prompt(&cat),
            "[E] WATER CORN  ·  [C] TAKE CLONE"
        );
        let sapling = at(STAGE_SAPLING, false);
        assert_eq!(sapling.prompt(&cat), "[E] OPEN PLANTER  ·  [C] TAKE CLONE");
        // A clone is cut from sapling to mature, not before or after.
        assert!(at(STAGE_MATURE, false).can_clone());
        assert!(!at(sim_core::farm::STAGE_SEEDLING, false).can_clone());
        assert!(!at(sim_core::farm::STAGE_FRUITING, false).can_clone());
        assert_eq!(
            at(sim_core::farm::STAGE_FRUITING, false).prompt(&cat),
            "[E] OPEN PLANTER"
        );
        assert_eq!(sapling.info(), "CORN SAPLING · 80% · XXXXXX");
        let mut dry = sapling;
        dry.plant.dry = true;
        dry.plant.genes = 2 + 2 * 5 + 3 * 25 + 4 * 125 + 625;
        assert_eq!(dry.info(), "CORN SAPLING · 80% · GGYHWX · NEEDS WATER");
        assert_eq!(sapling.tend(), None);
        assert_eq!(at(STAGE_RIPE, true).tend(), Some(sim_core::farm::TEND_PICK));

        // A ground plant has no planter: a skin waters it, and otherwise
        // `E` says nothing (its info line still shows).
        let ground = |stage: u8, water: bool| {
            let mut p = corn(stage, 0.0, 0.0, 0.0);
            p.spot = sim_core::farm::SPOT_GROUND;
            Pick {
                water_in_hand: water,
                ..fold_plant(Pick::default(), Some(p), None, (0.0, 0.0))
            }
        };
        assert_eq!(
            ground(STAGE_SAPLING, true).prompt(&cat),
            "[E] WATER CORN  ·  [C] TAKE CLONE"
        );
        assert_eq!(ground(STAGE_SAPLING, false).prompt(&cat), "[C] TAKE CLONE");
        assert_eq!(
            ground(sim_core::farm::STAGE_FRUITING, false).prompt(&cat),
            ""
        );
        assert_eq!(
            ground(sim_core::farm::STAGE_FRUITING, false).info(),
            "CORN FRUITING · 80% · XXXXXX"
        );
        assert_eq!(ground(STAGE_RIPE, false).prompt(&cat), "[E] PICK CORN");
    }
}
