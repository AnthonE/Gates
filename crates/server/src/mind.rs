//! The agent's decision layer (PLAYERS.md, "the model does not drive at
//! frame rate"). A decision source picks a **goal** from a small vocabulary;
//! the local controller (`explorer.rs`) carries it out on client-received
//! state and reports how it went. The source is asked when a goal ends
//! (done, failed, interrupted) or on a heartbeat, never more often than
//! once per [`THINK_INTERVAL`], one request outstanding.
//!
//! Everything a source reads is [`Summary`]: a fixed-size, copyable value
//! built only from what this client has received (`explorer::observe`).
//! Serialization, HTTP and child-process I/O stay on the worker thread, so
//! the input loop neither waits nor allocates. Defaults: `DECISIONS.md`
//! §open, "agent goals v0".

pub use crate::agent::build::Milestone;
use crate::agent::loadout::STAUNCHES;
use crate::agent::news::{Mark, News};
use crate::agent::orders::{self, Order};
use crate::agent::outing::{self, Abroad};
use crate::agent::society::Role;
use crate::character::{Knobs, RaidWhen};
use protocol::MAX_ITEM_NAME_BYTES;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// The floor between two requests: the operator's once-per-second ceiling.
pub const THINK_INTERVAL: Duration = Duration::from_secs(1);
/// How long an answer stays usable by default (`--timeout-ms`).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
/// Ask again after a goal has run this long. Proposed default.
pub const HEARTBEAT_SECS: u64 = 30;
/// Spend guard: requests per rolling hour window and per day window.
/// At either ceiling the bot pauses model decisions visibly. Proposed.
pub const MAX_REQUESTS_HOUR: u32 = 600;
pub const MAX_REQUESTS_DAY: u32 = 7200;
/// Bytes kept of a decision's one-line reason. Proposed default.
pub const REASON_BYTES: usize = 96;
/// Finished goals the page and the report remember. Proposed default.
pub const GOAL_HISTORY: usize = 8;
/// Pack entries and craftable names a summary carries.
pub const SUMMARY_ITEMS: usize = 16;
pub const SUMMARY_CRAFTS: usize = 8;
/// Materials the next part of the base is short of, as a summary carries them.
pub const SUMMARY_NEEDS: usize = crate::agent::build::NEED_ROWS;
/// What its box holds, as a summary carries it.
pub const SUMMARY_STORED: usize = crate::agent::stash::STORED_ROWS;
/// What the team's boxes hold together, as a summary carries it.
pub const SUMMARY_HOME_HOLDS: usize = 12;
/// The raw materials the next milestone comes down to, as a summary
/// carries them.
pub const SUMMARY_RAW: usize = crate::agent::plan::RAW_ROWS;
/// The scripted policy goes home to put things away once the pack is down
/// to this many free slots.
pub const SCRIPTED_STASH_FREE_SLOTS: u8 = 4;
/// A pack holding twice this of wood or stone sells the rest at THE GATE
/// once the base is done, and a society's farmer carrying this much gives
/// it to a work. What is gathered at all is [`SCRIPTED_RESERVE`]'s.
pub const SCRIPTED_PLENTY: u32 = 3000;
/// A barrel or crate known this near (metres) is worth taking on the way,
/// whatever the base needs.
pub const SCRIPTED_LOOT_NEAR_M: u8 = 40;
/// What the playbook goes on a loot run for when the base is short of it
/// and THE GATE is not selling it. Junk, parts and fuel come off barrels,
/// crates and oil barrels (`content/loot.toml`); since 2026-10-17 none of
/// them pays the raw materials, as none of Rust's does, so a run for
/// fragments or fat pays junk for the gate, or meets them on the way. Not
/// cloth: a body short of it goes to the hemp.
pub const LOOTED: [&str; 8] = [
    "Metal Fragments",
    "Low Grade Fuel",
    "Junk",
    "Rope",
    "Tarp",
    "Gears",
    "Animal Fat",
    "Sulfur",
];
/// The recycler, by catalog name (`agent::oven`), and the gears held before
/// one is worth making: two go into it, two are kept whole for the
/// revolver, the rest come apart in it.
pub const RECYCLER_ITEM: &str = crate::agent::oven::RECYCLER_ITEM;
const SCRIPTED_RECYCLER_GEARS: u32 = 5;
/// Ore, and what its furnace makes of it.
pub const SMELTS: [(&str, &str); 2] = [("Metal Ore", "Metal Fragments"), ("Sulfur Ore", "Sulfur")];
/// The deployable a body wakes on, by catalog name: what the playbook
/// crafts once it has stone tools.
pub const BAG_ITEM: &str = "Sleeping Bag";

/// What a raid plants, and how many the playbook keeps in the pack.
pub const SATCHEL_ITEM: &str = crate::agent::raid::SATCHEL_ITEM;
pub const SCRIPTED_SATCHELS: u32 = 4;
/// A scripted host (`agent::greet`) leaves THE GATE for food and water once
/// either is under the first, and is back when both are over the second (per
/// cent). Anybody wakes over the first: a host that had to fill up before it
/// set out was hours in coming.
pub const SCRIPTED_HOST_OUT_PCT: u32 = 12;
pub const SCRIPTED_HOST_FED_PCT: u32 = 40;
/// The scripted policy's "running low" line for food and water, percent of
/// the meter. Also the default for when a model is told a meter is low.
pub const SCRIPTED_LOW_METER_PCT: u32 = 40;
/// Under this share of food or water a crewmate stops looking for its crew
/// and looks for food: some minutes from starving. A body wakes on the beach
/// at 15 %, and the walk to its crew passes bushes.
pub const STARVING_PCT: u32 = 5;
/// Under this share of either a crewmate stops what it is at and finds some:
/// half an hour before it bites. Only a crew still forming did, and
/// founders stood at THE GATE at nothing for a day.
pub const HUNGRY_PCT: u32 = 25;
/// The same for a body on its own, under what it wakes with (15 % food, 20 %
/// water): it makes its first tools on that, as a player does, and eats the
/// berries it passes.
pub const LONE_HUNGRY_PCT: u32 = 10;
/// Food and water for a walk to THE GATE on the base's business.
pub const ERRAND_METER_PCT: u32 = 35;
/// What THE GATE's stalls sell that a base's steps take: short of one, a
/// body raises the junk for it on wood and stone.
pub const STALL_SOLD: [&str; 7] = [
    "Metal Fragments",
    "Low Grade Fuel",
    "Rope",
    "Gears",
    "Tarp",
    "Cloth",
    "Junk",
];
/// Wood or stone worth the walk to SALVAGE while more is in view, and with
/// none about.
pub const SELL_LOAD: u32 = 5000;
pub const SELL_LEAST: u32 = 2000;
/// A guard carrying this much of what the base is built of puts it in the
/// crew's boxes before it walks its ring.
pub const GUARD_STOW_AT: u32 = 500;
/// Food and water a body sets out for THE GATE with, at least (per cent).
pub const SCRIPTED_TRIP_METER_PCT: u32 = 55;
/// The scripted policy runs from a fight below this share of health (the
/// fight reflex answers one above it), and heals below the second when
/// nobody is about.
pub const SCRIPTED_FLEE_HP_PCT: u32 = 30;
pub const SCRIPTED_HEAL_HP_PCT: u32 = 60;

/// An item name as the wire catalog spells it, restricted to printable
/// ASCII so it can be shown, logged and sent without escaping surprises.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Name {
    bytes: [u8; MAX_ITEM_NAME_BYTES],
    len: u8,
}

impl Name {
    pub const EMPTY: Self = Self {
        bytes: [0; MAX_ITEM_NAME_BYTES],
        len: 0,
    };

    /// `None` for an empty, oversize or non-printable name — such an item
    /// is left out of every summary rather than sent escaped.
    pub fn new(raw: &[u8]) -> Option<Self> {
        if raw.is_empty() || raw.len() > MAX_ITEM_NAME_BYTES {
            return None;
        }
        if !raw.iter().all(|b| (0x20..=0x7e).contains(b)) {
            return None;
        }
        let mut bytes = [0; MAX_ITEM_NAME_BYTES];
        bytes[..raw.len()].copy_from_slice(raw);
        Some(Self {
            bytes,
            len: raw.len() as u8,
        })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }

    pub fn as_str(&self) -> &str {
        // Construction admits printable ASCII only.
        std::str::from_utf8(self.as_bytes()).unwrap_or("")
    }
}

impl std::fmt::Debug for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

/// What a decision source may ask the body to do. Nothing here is a step:
/// each goal is a local skill that runs until it succeeds or fails.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Goal {
    Explore,
    GatherWood,
    GatherStone,
    GatherOre,
    /// Pick a berry bush: food and water.
    Forage,
    /// Pick hemp: cloth.
    GatherHemp,
    /// Craft one of the named item, resolved through the wire catalog and
    /// recipe table when it starts. Never an index.
    Craft(Name),
    Eat,
    Drink,
    Flee,
    Wait,
    /// Fight the nearest player in sight.
    Fight,
    /// Kill the nearest animal in sight.
    Hunt,
    /// Use meds from the pack.
    Heal,
    /// Put a sleeping bag down near here: somewhere to wake that is not
    /// the beach.
    Bag,
    /// The team's boxes are full: put another box down on the base's floor,
    /// crafting one first when the pack holds none (#551, #552).
    AddBox,
    /// Walk back to the backpack this body dropped where it died, and take
    /// what it held.
    Recover,
    /// Work on the base: choose a plot if there is none, then build the
    /// next milestone as far as the pack pays for it.
    Build,
    /// Walk home and in through its own doors, shutting them behind.
    GoHome,
    /// Go home and see to it: feed the cupboard when its stock runs low,
    /// put away what the belt does not keep, take out what the base needs.
    Stash,
    /// Go for the barrels, crates and caches it knows of, or the nearest
    /// place on the map that has them: smash, open, take.
    Loot,
    /// Cook the raw meat in the pack at a fire, putting one down if there
    /// is none near.
    Cook,
    /// Stand by a lit fire, putting one down and lighting it if none is
    /// near, until the cold is gone and the body has mended what a fire's
    /// comfort mends (`sim_core::exposure`: to 80 % hp, fast). Rust's answer
    /// to a freezing night and to a fight lost with no meds left.
    Warm,
    /// Take salvaged parts apart at its recycler, putting it down if
    /// none stands near: junk, fragments and cloth.
    Recycle,
    /// Take a found thing it has no blueprint for, and the junk it costs,
    /// to THE GATE's research table, and read the paper it makes
    /// (`agent::oven`, `Work::Research`).
    Research,
    /// Home is under attack or damaged: in through the doors, the fight
    /// met from inside, then the damage mended and the doors shut.
    Defend,
    /// Break into the weakest base it has seen that is worth it, with
    /// satchels or blows, and take what its boxes hold.
    Raid,
    /// Say yes to the team invite waiting on it (wire v108).
    JoinTeam,
    /// Invite the person beside it to its team: the invite a player sends
    /// with N (wire v108). Offered while it has no team or leads one with
    /// room, and a person who is not an agent stands within reach.
    Invite,
    /// Stay with its nearest teammate, and fight whoever goes for them.
    Follow,
    /// Its friend (`--friend`) is on the island and not on its team: walk
    /// to THE GATE and wait there, the place they know to find it, until
    /// they are in reach of an invite.
    Meet,
    /// Take what the pack carries past the belt to the team's chest, and
    /// put it in.
    Deliver,
    /// A supply run: gather the kind a few minutes, then deliver it.
    SupplyWood,
    SupplyStone,
    SupplyOre,
    SupplyHemp,
    /// Buy the named item with junk at THE GATE's stall that sells it.
    Buy(Name),
    /// Sell the named item for junk at THE GATE's SALVAGE stall.
    Sell(Name),
    /// Take what the nearest open work takes to it and put it in, or fuel
    /// a lit one (`ARC.md`).
    FeedWork,
    /// Walk to the nearest stone it has not read and read it: it teaches
    /// the glyphs it names, and some hold a lock's answer (`ARC.md` F6).
    ReadStone,
    /// Turn a lock's dials to the answer a stone gave it; the last turn
    /// pays (`ARC.md` F7).
    SolveLock,
    /// Swipe the keycard it carries at its door in the Black Ziggurat and
    /// walk into the room behind it.
    SwipeCard,
    /// Walk a ring of posts round home, looking out, and take on whoever
    /// comes into the ward armed or fighting (`agent::society`).
    Patrol,
    /// Keep the crew's vending machine (`agent::shop`): put it down outside
    /// the base, take its junk out, put the wares in, set its prices.
    KeepShop,
    /// Walk up to its founder and hand over the wood, stone and ore the
    /// pack carries for the base (`agent::society`).
    HandOver,
    /// Hand every stack of the named item it carries to its friend
    /// (`--friend`) or the teammate in hand reach: the give a player makes
    /// with `B` (`TRUST_GIVE`). Offered, one per item in the
    /// pack, to the sources `Go` is offered to, while one of them stands in
    /// hand reach.
    Give(Name),
    /// Join the crew of its team's cupboard, Rust's tool-cupboard
    /// authorization: in through the team's doors to it, then the team's
    /// code at its lock (the code is the invitation, `deploy::hearth_admits`)
    /// or, at a bare one, the crew's join (`ACCESS_OP_CREW_JOIN`), the keys a
    /// player presses there. Offered while it knows the team's cupboard and
    /// is not on its crew.
    Authorize,
    /// Walk to the named public place (THE GATE, a work, a lock: the names
    /// `places` gives them) and stop there. Offered only to a source that
    /// is sent `places` (an external one); an agent asked for a plain trip
    /// to THE GATE, having walked there by trades (2026-10-18).
    Go(Name),
    /// Walk anywhere: so many metres toward a bearing from where the body
    /// faces, and stop (`walk:ahead-left:300`). The observation carries no
    /// coordinates, so a mind steers the way it reads the world, by bearing
    /// and a leg at a time (operator, 2026-10-19: "so he can go anywhere").
    /// Offered to the same sources as `Go`, as one template, [`Walk::ANY`],
    /// that every walk answers to.
    Walk(Walk),
    /// `follow`, after one teammate: the one the request's `team.teammates`
    /// lists at this slot, from 1 (`follow:m2`). A slot, never a name.
    /// Offered, one per teammate, to the sources `Walk` is offered to.
    FollowMate(u8),
    /// Walk up to one teammate, by slot as `FollowMate`, and stop at hand
    /// reach (`reach:m2`).
    ReachMate(u8),
    /// Hand every stack of the named item to one teammate, by slot, walking
    /// up to them first (`give:m2:Wood`). Offered as a form per teammate
    /// (`give:m2:<item>`, the item `Name::EMPTY`); a live answer only, never
    /// a plan step.
    GiveMate(u8, Name),
    /// Heal one teammate, by slot as `FollowMate` (`heal:m2`): walk up to
    /// them and use a bandage or a syringe on them, the treat a player
    /// sends with `E` and one in hand (`Command::Treat` on someone
    /// standing). The shard sends nobody's hp but one's own, so it is
    /// offered for a teammate who looks hurt (`explorer`'s
    /// `sense_hurt_mates`: down or dead lately, struck at, or asking for
    /// it), up and in sight, while the pack holds a med that heals another.
    HealMate(u8),
    /// Bring one downed teammate back up, by slot as `FollowMate`
    /// (`revive:m2`): walk up to the body and use a syringe on it, the
    /// treat a player sends with `E` and one in hand (`Command::Treat` on
    /// someone down: they stand at once). Offered while that teammate lies
    /// downed in sight and the pack holds a med that revives.
    ReviveMate(u8),
    /// Give a sleeping bag of mine to one teammate, by slot as `FollowMate`
    /// (`give_bag:m2`): walk to my nearest bag, look at it and give it, the
    /// GIVE BAG a player presses on the TEAM screen `E` on their bag opens
    /// (`ActionMsg::BagGive`). Offered while a bag of mine is down and the
    /// teammate is not one it gave a bag to or found at the bag cap; a live
    /// answer only, never a plan step.
    GiveBag(u8),
    /// Go out along its road to a convoy, walk beside it to the town and
    /// fight whoever comes at it (`agent::convoy`).
    Escort,
    /// Wait off a convoy's road for it, and take what its beasts carry.
    Ambush,
    /// Out with its crew (`agent::company`): to the meeting place, together to
    /// somewhere that keeps crates, and home.
    GroupRun,
    /// Go to the announced thing of this name (`Summary::marks`, or a
    /// landmark's vault as THE SEVERED GATE opens), wait off it until it
    /// opens and take what it holds (`agent::claim`).
    Claim(Name),
    /// Mend the worst-worn thing the pack can pay to mend at the workbench
    /// in reach (`ActionMsg::RepairItem`, the item card's Repair), or charge
    /// strange gear off a Warm Cell, bench or none. Offered while either
    /// would go through.
    Repair,
    /// `follow`, after a stranger whose nametag it aimed at within
    /// [`NEAR_AIM_M`] lately: the one `team.near` lists at this slot, from 1
    /// (`follow:n1`).
    FollowNear(u8),
    /// Stand where it is, guard up, so many seconds (`hold:20`): `wait` with
    /// the length a mind picks, up to [`HOLD_MAX_S`]. Offered as one
    /// template, [`HOLD_ANY`], to the sources `Walk` is offered to.
    Hold(u16),
}

/// Strangers a request lists by slot (`team.near`), and how near one stood
/// when its nametag was aimed at.
pub const NEAR_MAX: usize = 4;
pub const NEAR_AIM_M: f32 = 8.0;

/// The offer of any hold: its label is the form a mind fills in.
pub const HOLD_ANY: Goal = Goal::Hold(0);
/// A hold's seconds: at least one, at most one heartbeat's worth.
pub const HOLD_MAX_S: u16 = 30;

/// `<seconds>`, within 1..=[`HOLD_MAX_S`].
fn hold_secs(s: &str) -> Option<u16> {
    let n: u16 = s.parse().ok()?;
    (1..=HOLD_MAX_S).contains(&n).then_some(n)
}

/// One leg of a walk: a bearing (`BEARINGS`' index, clockwise from ahead)
/// and how far.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Walk {
    pub bearing: u8,
    pub metres: u16,
}

impl Walk {
    /// The offer: any walk. Its label is the form a mind fills in.
    pub const ANY: Self = Self {
        bearing: u8::MAX,
        metres: 0,
    };
    pub const MIN_M: u16 = 10;
    pub const MAX_M: u16 = 600;

    /// `<bearing>:<metres>`, the bearing one of `BEARINGS` and the metres
    /// within [`Self::MIN_M`]..=[`Self::MAX_M`].
    pub fn parse(s: &str) -> Option<Self> {
        let (b, m) = s.split_once(':')?;
        let bearing = BEARINGS.iter().position(|w| *w == b)? as u8;
        let metres: u16 = m.parse().ok()?;
        (Self::MIN_M..=Self::MAX_M)
            .contains(&metres)
            .then_some(Self { bearing, metres })
    }
}

/// `craft:` plus the longest catalog name.
pub const LABEL_BYTES: usize = 6 + MAX_ITEM_NAME_BYTES;

/// A goal's wire spelling in fixed storage, e.g. `gather_wood` or
/// `craft:Stone Hatchet`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Label {
    bytes: [u8; LABEL_BYTES],
    len: u8,
}

impl Label {
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }
}

impl std::fmt::Debug for Label {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Goal {
    /// Every goal but the per-item craft, in the order they are offered.
    pub const FIXED: [Goal; 47] = [
        Goal::Explore,
        Goal::GatherWood,
        Goal::GatherStone,
        Goal::GatherOre,
        Goal::Forage,
        Goal::GatherHemp,
        Goal::Eat,
        Goal::Drink,
        Goal::Flee,
        Goal::Wait,
        Goal::Fight,
        Goal::Hunt,
        Goal::Heal,
        Goal::Bag,
        Goal::Recover,
        Goal::Build,
        Goal::GoHome,
        Goal::Stash,
        Goal::Loot,
        Goal::Cook,
        Goal::Warm,
        Goal::Recycle,
        Goal::Research,
        Goal::Defend,
        Goal::Raid,
        Goal::JoinTeam,
        Goal::Invite,
        Goal::Follow,
        Goal::Meet,
        Goal::Deliver,
        Goal::SupplyWood,
        Goal::SupplyStone,
        Goal::SupplyOre,
        Goal::SupplyHemp,
        Goal::FeedWork,
        Goal::ReadStone,
        Goal::SolveLock,
        Goal::SwipeCard,
        Goal::Patrol,
        Goal::KeepShop,
        Goal::HandOver,
        Goal::Authorize,
        Goal::AddBox,
        Goal::Repair,
        Goal::Escort,
        Goal::Ambush,
        Goal::GroupRun,
    ];

    /// The vocabulary's base keys, for documentation and tests.
    pub fn key(self) -> &'static str {
        match self {
            Goal::Explore => "explore",
            Goal::GatherWood => "gather_wood",
            Goal::GatherStone => "gather_stone",
            Goal::GatherOre => "gather_ore",
            Goal::Forage => "forage",
            Goal::GatherHemp => "gather_hemp",
            Goal::Craft(_) => "craft",
            Goal::Eat => "eat",
            Goal::Drink => "drink",
            Goal::Flee => "flee",
            Goal::Wait => "wait",
            Goal::Fight => "fight",
            Goal::Hunt => "hunt",
            Goal::Heal => "heal",
            Goal::Bag => "bag",
            Goal::AddBox => "add_box",
            Goal::Recover => "recover",
            Goal::Build => "build",
            Goal::GoHome => "go_home",
            Goal::Stash => "stash",
            Goal::Loot => "loot",
            Goal::Cook => "cook",
            Goal::Warm => "warm",
            Goal::Recycle => "recycle",
            Goal::Research => "research",
            Goal::Defend => "defend",
            Goal::Raid => "raid",
            Goal::JoinTeam => "join_team",
            Goal::Invite => "invite",
            Goal::Follow => "follow",
            Goal::Meet => "meet",
            Goal::Deliver => "deliver",
            Goal::SupplyWood => "supply_wood",
            Goal::SupplyStone => "supply_stone",
            Goal::SupplyOre => "supply_ore",
            Goal::SupplyHemp => "supply_hemp",
            Goal::Buy(_) => "buy",
            Goal::Sell(_) => "sell",
            Goal::FeedWork => "feed_work",
            Goal::ReadStone => "read_stone",
            Goal::SolveLock => "solve_lock",
            Goal::SwipeCard => "swipe_card",
            Goal::Patrol => "patrol",
            Goal::KeepShop => "keep_shop",
            Goal::HandOver => "hand_over",
            Goal::Give(_) => "give",
            Goal::Authorize => "authorize",
            Goal::Go(_) => "go",
            Goal::Walk(_) => "walk",
            Goal::Hold(_) => "hold",
            Goal::FollowMate(_) | Goal::FollowNear(_) => "follow",
            Goal::ReachMate(_) => "reach",
            Goal::GiveMate(..) => "give",
            Goal::HealMate(_) => "heal",
            Goal::ReviveMate(_) => "revive",
            Goal::GiveBag(_) => "give_bag",
            Goal::Repair => "repair",
            Goal::Escort => "escort",
            Goal::Ambush => "ambush",
            Goal::GroupRun => "group_run",
            Goal::Claim(_) => "claim",
        }
    }

    pub fn label(self) -> Label {
        let mut bytes = [0u8; LABEL_BYTES];
        let mut len = 0;
        let mut put = |s: &[u8]| {
            let n = s.len().min(LABEL_BYTES - len);
            bytes[len..len + n].copy_from_slice(&s[..n]);
            len += n;
        };
        put(self.key().as_bytes());
        if let Goal::Craft(name)
        | Goal::Buy(name)
        | Goal::Sell(name)
        | Goal::Go(name)
        | Goal::Claim(name)
        | Goal::Give(name) = self
        {
            put(b":");
            put(name.as_bytes());
        }
        if let Goal::Walk(w) = self {
            match BEARINGS.get(usize::from(w.bearing)) {
                Some(b) if w != Walk::ANY => {
                    put(b":");
                    put(b.as_bytes());
                    put(b":");
                    put(w.metres.to_string().as_bytes());
                }
                _ => put(b":<bearing>:<metres>"),
            }
        }
        if let Goal::FollowMate(slot)
        | Goal::ReachMate(slot)
        | Goal::GiveMate(slot, _)
        | Goal::HealMate(slot)
        | Goal::ReviveMate(slot)
        | Goal::GiveBag(slot) = self
        {
            put(b":m");
            put(slot.to_string().as_bytes());
        }
        if let Goal::FollowNear(slot) = self {
            put(b":n");
            put(slot.to_string().as_bytes());
        }
        if let Goal::GiveMate(_, item) = self {
            put(b":");
            match item {
                Name::EMPTY => put(b"<item>"),
                n => put(n.as_bytes()),
            }
        }
        if let Goal::Hold(secs) = self {
            put(b":");
            match secs {
                0 => put(b"<seconds>"),
                n => put(n.to_string().as_bytes()),
            }
        }
        Label {
            bytes,
            len: len as u8,
        }
    }

    /// A supply run: gather, then fill the team's chest.
    pub fn supplies(self) -> bool {
        matches!(
            self,
            Goal::SupplyWood | Goal::SupplyStone | Goal::SupplyOre | Goal::SupplyHemp
        )
    }

    /// Any goal by its label, offered now or not: a plan names goals for
    /// later (`Plan`).
    pub fn named(label: &str) -> Option<Goal> {
        if let Some(g) = Goal::FIXED
            .iter()
            .copied()
            .find(|g| g.label().as_str() == label)
        {
            return Some(g);
        }
        let (key, name) = label.split_once(':')?;
        if key == "walk" {
            return Walk::parse(name).map(Goal::Walk);
        }
        if key == "hold" {
            return hold_secs(name).map(Goal::Hold);
        }
        let mate = |s: &str| -> Option<u8> {
            let slot: u8 = s.strip_prefix('m')?.parse().ok()?;
            (1..=protocol::TEAM_MAX as u8)
                .contains(&slot)
                .then_some(slot)
        };
        if key == "follow" {
            if let Some(n) = name.strip_prefix('n') {
                let slot: u8 = n.parse().ok()?;
                return (1..=NEAR_MAX as u8)
                    .contains(&slot)
                    .then_some(Goal::FollowNear(slot));
            }
            return mate(name).map(Goal::FollowMate);
        }
        if key == "reach" {
            return mate(name).map(Goal::ReachMate);
        }
        if key == "heal" {
            return mate(name).map(Goal::HealMate);
        }
        if key == "revive" {
            return mate(name).map(Goal::ReviveMate);
        }
        if key == "give_bag" {
            return mate(name).map(Goal::GiveBag);
        }
        if key == "give" {
            if let Some((slot, item)) = name.split_once(':') {
                let slot = mate(slot)?;
                // The form itself: what an offer lists, never an answer.
                if item == "<item>" {
                    return Some(Goal::GiveMate(slot, Name::EMPTY));
                }
                let item = Name::new(item.as_bytes()).filter(|n| *n != Name::EMPTY)?;
                return Some(Goal::GiveMate(slot, item));
            }
        }
        let name = Name::new(name.as_bytes())?;
        match key {
            "craft" => Some(Goal::Craft(name)),
            "buy" => Some(Goal::Buy(name)),
            "sell" => Some(Goal::Sell(name)),
            "go" => Some(Goal::Go(name)),
            "claim" => Some(Goal::Claim(name)),
            "give" => Some(Goal::Give(name)),
            _ => None,
        }
    }

    /// Strict: a label must name one of the goals actually offered.
    pub fn parse(label: &str, offered: &[Goal]) -> Option<Goal> {
        if let Some(leg) = label.strip_prefix("walk:") {
            return Walk::parse(leg)
                .filter(|_| offered.contains(&Goal::Walk(Walk::ANY)))
                .map(Goal::Walk);
        }
        if let Some(Goal::GiveMate(slot, item)) = label
            .starts_with("give:m")
            .then(|| Goal::named(label))
            .flatten()
        {
            return (item != Name::EMPTY && offered.contains(&Goal::GiveMate(slot, Name::EMPTY)))
                .then_some(Goal::GiveMate(slot, item));
        }
        if let Some(secs) = label.strip_prefix("hold:") {
            return hold_secs(secs)
                .filter(|_| offered.contains(&HOLD_ANY))
                .map(Goal::Hold);
        }
        offered
            .iter()
            .copied()
            .find(|g| g.label().as_str() == label)
    }

    /// What the goal means, in the words a source is given. Worker only.
    pub fn describe(self) -> String {
        match self {
            Goal::Explore => "Walk somewhere new.".into(),
            Goal::GatherWood => "Chop a tree in view; wood makes tools.".into(),
            Goal::GatherStone => "Mine a stone node in view.".into(),
            Goal::GatherOre => "Mine a metal or sulfur node in view.".into(),
            Goal::Forage => "Pick a berry bush in view: berries for food and water.".into(),
            Goal::GatherHemp => "Pick hemp in view; cloth makes bags and bandages.".into(),
            Goal::Craft(name) => format!("Craft one {}.", name.as_str()),
            Goal::Eat => "Eat from the pack until food is mostly full.".into(),
            Goal::Drink => "Drink until water is mostly full: juicy food, else the sea (costs health).".into(),
            Goal::Flee => "Run from the players or animals in view.".into(),
            Goal::Wait => "Stand still a few seconds.".into(),
            Goal::Fight => "Fight the nearest player in view; backs off if losing.".into(),
            Goal::Hunt => "Kill the nearest animal in view for meat and hide.".into(),
            Goal::Heal => "Use bandages or a medkit.".into(),
            Goal::Bag => "Put a sleeping bag down to wake beside: here, or on the team's floor if you live there.".into(),
            Goal::AddBox => "The team's boxes are full: put the box in your pack down on the team's floor for more room.".into(),
            Goal::Recover => "Walk back to the death backpack and take what it holds.".into(),
            Goal::Build => "Build the next part of the base from the pack; choose a plot if none.".into(),
            Goal::GoHome => "Walk home and in, shutting the doors.".into(),
            Goal::Stash => {
                "Go home: feed the cupboard, box what the belt does not need, take out what the base needs.".into()
            }
            Goal::Loot => "Smash known barrels and empty crates, or go to the nearest loot place.".into(),
            Goal::Cook => "Cook raw meat at a fire, putting one down if none is near.".into(),
            Goal::Warm => "Sit by a lit fire (lights one) until warm and mended to 80%.".into(),
            Goal::Recycle => "Recycle the salvaged parts for junk.".into(),
            Goal::Research => "Research a found thing you have no blueprint for at THE GATE's table, for junk.".into(),
            Goal::Defend => "Home is attacked or damaged: get inside, fight from there, then repair it.".into(),
            Goal::Raid => "Break into the weakest base worth it and take what its boxes hold.".into(),
            Goal::JoinTeam => "Accept the team invite.".into(),
            Goal::Invite => "Invite the player beside you to your team.".into(),
            Goal::Follow => "Stay with a teammate; fight their attackers.".into(),
            Goal::Meet => {
                "Walk to THE GATE and wait there for your friend, or as its host for a newcomer, then team up.".into()
            }
            Goal::Deliver => "Put the pack in the team's box.".into(),
            Goal::SupplyWood => "Chop wood, then put it in the team's box.".into(),
            Goal::SupplyStone => "Mine stone, then put it in the team's box.".into(),
            Goal::SupplyOre => "Mine ore, then put it in the team's box.".into(),
            Goal::SupplyHemp => "Pick hemp, then put it in the team's box.".into(),
            Goal::Buy(name) => format!("Buy {} with junk at the gate.", name.as_str()),
            Goal::Sell(name) => format!("Sell {} for junk at the gate.", name.as_str()),
            Goal::FeedWork => "Give the nearest open work what it needs, or fuel a lit one.".into(),
            Goal::ReadStone => "Read the nearest unread stone: learn its glyphs; some give a lock's answer.".into(),
            Goal::SolveLock => "Turn a lock's dials to the answer a stone gave; the last turn pays.".into(),
            Goal::SwipeCard => "Swipe your keycard at its ziggurat door and walk into the room.".into(),
            Goal::Patrol => "Walk a ring round home; fight whoever comes in armed or fighting.".into(),
            Goal::KeepShop => "Stock the crew's vending machine, set its prices, take its junk.".into(),
            Goal::HandOver => "Give your founder, face to face, the wood, stone and ore you carry (the team's box is deliver).".into(),
            Goal::Give(name) => format!(
                "Hand all the {} you carry to your friend, or the teammate beside you.",
                name.as_str()
            ),
            Goal::Authorize => {
                "Get on your team's cupboard: walk in to it and enter the team's code at its \
                 lock (or join a bare one), so you may build and sleep in the base."
                    .into()
            }
            Goal::Go(name) => format!("Walk to {} and stop there.", name.as_str()),
            Goal::Walk(w) if w == Walk::ANY => format!(
                "Walk anywhere and stop: fill in a bearing from where you face ({}) and \
                 {}-{} metres, e.g. walk:ahead-left:300.",
                BEARINGS.join(", "),
                Walk::MIN_M,
                Walk::MAX_M
            ),
            Goal::Walk(w) => format!(
                "Walk {} m {} and stop.",
                w.metres,
                BEARINGS.get(usize::from(w.bearing)).unwrap_or(&"ahead")
            ),
            Goal::Hold(0) => format!(
                "Stand guard where you are: fill in 1-{HOLD_MAX_S} seconds, e.g. hold:20. \
                 You still answer a blow."
            ),
            Goal::Hold(n) => format!("Stand guard here {n} s."),
            Goal::FollowMate(k) => format!(
                "Stay with teammate {k} (team.teammates' {k}th); fight their attackers."
            ),
            Goal::ReachMate(k) => format!(
                "Walk up to teammate {k} (team.teammates' {k}th) and stop in hand reach."
            ),
            Goal::GiveMate(k, Name::EMPTY) => format!(
                "Hand an item to teammate {k} (team.teammates' {k}th), walking up to them: \
                 fill in what the pack holds, e.g. give:m{k}:Wood."
            ),
            Goal::GiveMate(k, item) => format!(
                "Walk up to teammate {k} and hand them every {} I carry.",
                item.as_str()
            ),
            Goal::FollowNear(k) => format!(
                "Stay with the stranger team.near lists {k}th, whose nametag you aimed at."
            ),
            Goal::HealMate(k) => format!(
                "Heal teammate {k} (team.teammates' {k}th), who looks hurt: walk up and use a \
                 bandage or syringe on them. One already whole refuses it and keeps the med."
            ),
            Goal::ReviveMate(k) => format!(
                "Revive teammate {k} (team.teammates' {k}th), downed in view: walk up and use a \
                 syringe on them, and they stand at once."
            ),
            Goal::GiveBag(k) => format!(
                "Give teammate {k} (team.teammates' {k}th) my nearest sleeping bag: it becomes \
                 theirs to wake on, and mine no longer."
            ),
            Goal::Escort => "Go out to the convoy, walk beside it to the town and fight whoever \
                 comes at it: seeing it in shares the credit of its load."
                .into(),
            Goal::Ambush => "Wait beside the convoy's road, kill its pack beasts and take what \
                 they carry. Whoever walks with them will fight you."
                .into(),
            Goal::GroupRun => "Go on the crew's run: meet at the base, keep together to the place, \
                 loot it and walk home. Whoever came along gets a share."
                .into(),
            Goal::Claim(name) => format!(
                "Go to the {}, wait off it until it opens and take what it holds. Everybody \
                 was told of it.",
                name.as_str()
            ),
            Goal::Repair => "Repair what repair_would_mend names: the worst-worn thing you carry, \
                 at the workbench here, for a share of its recipe; or strange gear under half its \
                 charge, which needs no bench and uses up one Warm Cell."
                .into(),
        }
    }
}

/// Why a goal stopped, or stopped early. Integer-like and copyable.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    NoTool,
    NotFound,
    Stuck,
    PackFull,
    NoRecipe,
    MissingInputs,
    Refused,
    NoFood,
    NoWater,
    NoAnswer,
    TooHurt,
    Hit,
    Died,
    Wounded,
    Replaced,
    Fight,
    Won,
    Lost,
    Escaped,
    NoMeds,
    Hostile,
    NoSpot,
    /// The session is ending: home, to sleep behind shut doors.
    LogOff,
    /// A lock in the way, and no code for it.
    Locked,
    /// The one it walks to is behind walls, where a hand-over does not
    /// follow (#503).
    Walled,
    /// A door on its walk would not open for it: not the goal's own
    /// target refusing (#508).
    Door,
    BoxFull,
    /// Marked hostile: the gate's guns would shoot it.
    Wanted,
    /// The invite it was to say yes to was gone: lapsed, or taken back.
    NoInvite,
    /// What it reached for, `E` would not take from where it stood:
    /// something else nearer is on the aim line. Nothing was sent.
    Blocked,
    /// Its session ended (a shift's end, a dropped link) while it ran.
    Session,
    /// A work refused the verb, with this code (`sim_core::works::REFUSE_A_*`).
    ArcRefused(u8),
    /// The teammate a heal was for was whole: full health, not bleeding
    /// (`REFUSE_C_FULL`).
    Whole,
    /// The goal's own time ran out before it was done (its `*_GOAL_SECS`):
    /// not a wall, so the same goal may well do from here.
    OutOfTime,
    /// No way to it from here, and no door near it to go in by: walls in
    /// the way of a trip into a base, or none to try.
    NoWayIn,
    /// On the spot it crafts from and still out of its station's reach: the
    /// station stands somewhere else than that spot reaches.
    StationOutOfReach,
    /// The watchdog's (`agent::wedge`): half a minute trying to move the
    /// body and it never left a metre's box, so the goal ended and the body
    /// backed off.
    Wedged,
    /// The route's map had no way to it from here
    /// ([`crate::agent::route::Route::blocked_why`]): the grid's plan or the
    /// long way round's search found none, or no flight leads down.
    NoPath,
    /// Held out to them try after try ([`crate::agent::society::HAND_TRIES`])
    /// at arm's length, and it never landed: a give whose stack never left
    /// the pack, a treat the shard never answered.
    NeverLanded,
    /// A gather gave up one target after another
    /// ([`crate::explorer::MAX_ABANDONS`]), each for getting no nearer: the
    /// ones in sight here are out of its reach.
    OutOfReach,
}

impl Why {
    pub fn text(self) -> &'static str {
        match self {
            Why::NoTool => "no working tool in the belt",
            Why::NotFound => "none in sight",
            Why::Stuck => "could not reach a target",
            Why::PackFull => "the pack is full",
            Why::NoRecipe => "no recipe this player can use",
            Why::MissingInputs => "not enough materials",
            Why::Refused => "the server refused it",
            Why::NoFood => "nothing edible in the pack",
            Why::NoWater => "no water in reach or in sight",
            Why::NoAnswer => "no answer from the server",
            Why::TooHurt => "too hurt to drink sea water",
            Why::Hit => "took a hit",
            Why::Died => "died",
            Why::Wounded => "went down wounded",
            Why::Replaced => "a new goal replaced it",
            Why::Fight => "a fight outlasted it",
            Why::Won => "won the fight",
            Why::Lost => "lost the fight",
            Why::Escaped => "got away from a losing fight",
            Why::NoMeds => "no bandage or medkit in the pack",
            Why::Hostile => "someone dangerous is in view",
            Why::NoSpot => "no spot here takes it",
            Why::LogOff => "the session is ending, so it went home",
            Why::Locked => "a lock it has no code for is in the way",
            Why::Door => "a door on the way would not open for it, so it never got out to the target",
            Why::Walled => "they are behind walls or a shut door, where a hand-over does not follow; deliver puts the pack in the team's box",
            Why::BoxFull => "the box is full",
            Why::Wanted => "it attacked a player lately, and the gate's guns would shoot it",
            Why::NoInvite => "no invite was waiting any more",
            Why::Blocked => "something else is in the way of it, so it could not reach it",
            Why::Session => "the session ended while it ran",
            Why::ArcRefused(code) => arc_refusal(code),
            Why::Whole => "they were already whole (full health, not bleeding): nothing was spent",
            Why::OutOfTime => "ran out of time before it was done",
            Why::NoWayIn => {
                "no way to it from here: walls in the way, and no door near it that it could use"
            }
            Why::StationOutOfReach => {
                "its station is out of reach from where it stands to craft; the station was moved \
                 or blocked"
            }
            Why::Wedged => {
                "wedged: half a minute trying to move and the body never got anywhere, so it \
                 backed off"
            }
            Why::NoPath => "no way to it on the map from here: water, cliffs or walls all round it",
            Why::NeverLanded => {
                "held it out to them again and again and it never landed: out of hand's reach \
                 (another floor, or moving off), or no answer came"
            }
            Why::OutOfReach => {
                "got no nearer to one after another and gave each up: the ones in sight here are \
                 out of reach (up a crag, behind walls, out in the water)"
            }
        }
    }

    /// Came to nothing short of where it was going: no way there
    /// ([`Why::Stuck`], [`Why::NoWayIn`], [`Why::NoPath`]), wedged on the
    /// way ([`Why::Wedged`]), every target out of reach
    /// ([`Why::OutOfReach`]) or out of time on the way ([`Why::OutOfTime`]).
    /// What used to read "could not reach a target" all through, so what a
    /// stuck goal sets off, an unreached one does. Not
    /// [`Why::NeverLanded`]: that one got to arm's length.
    pub fn unreached(self) -> bool {
        matches!(
            self,
            Why::Stuck
                | Why::OutOfTime
                | Why::NoWayIn
                | Why::NoPath
                | Why::Wedged
                | Why::OutOfReach
        )
    }
}

/// [`Why::ArcRefused`]'s words: the server's own reason, so a feed that
/// keeps failing says why.
fn arc_refusal(code: u8) -> &'static str {
    use sim_core::works::*;
    match u32::from(code) {
        REFUSE_A_KIND => "the server refused it: not a verb that work takes (or the body was down)",
        REFUSE_A_REACH => "the server refused it: not in reach of the work's terminal",
        REFUSE_A_SEALED => "the server refused it: the work has not opened yet",
        REFUSE_A_NOTHING => "the server refused it: the pack holds nothing the work still needs",
        REFUSE_A_LIT => "the server refused it: the work is already lit and takes only fuel",
        REFUSE_A_COLD => "the server refused it: fuel for a work that is not lit",
        REFUSE_A_FULL => "the server refused it: the work's tank is full",
        REFUSE_A_RESTING => "the server refused it: the mechanism is resting after a solve",
        REFUSE_A_SHUT => "the server refused it: the exchange has not opened",
        REFUSE_A_CAP => "the server refused it: this wallet has taken out all the wipe allows",
        REFUSE_A_COUNTING => {
            "the server refused it: the work's quota is met and it is counting down"
        }
        REFUSE_A_COFFER => "the server refused it: the coffer is shut and cold",
        _ => "the server refused it, with a code this build does not know",
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    Running,
    Done,
    Failed(Why),
    Interrupted(Why),
}

impl Outcome {
    pub fn word(self) -> &'static str {
        match self {
            Outcome::Running => "running",
            Outcome::Done => "done",
            Outcome::Failed(_) => "failed",
            Outcome::Interrupted(_) => "interrupted",
        }
    }

    pub fn why(self) -> Option<Why> {
        match self {
            Outcome::Failed(w) | Outcome::Interrupted(w) => Some(w),
            _ => None,
        }
    }
}

/// One goal as it ran. `gained` is units received (gathered, crafted,
/// eaten or drunk); `secs` is play time spent on it; `by` is who chose it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Report {
    pub goal: Goal,
    pub outcome: Outcome,
    pub gained: u32,
    pub secs: u32,
    pub by: By,
}

/// Who chose a goal: the mind, the autopilot on a turn it played for the
/// mind (`autopilot::is_autopilot`), or the body itself (the walk home at
/// a session's end).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum By {
    #[default]
    Mind,
    Autopilot,
    Body,
}

impl By {
    /// As the mind reads it.
    pub fn word(self) -> &'static str {
        match self {
            By::Mind => "you",
            By::Autopilot => "autopilot",
            By::Body => "body",
        }
    }
}

/// What became of the last answer the body took from its decision source
/// (`Summary::answer`): a mind that chose a goal that never ran is told
/// so, and why, instead of choosing it again and again (#548, #599).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fate {
    /// It began.
    Played,
    /// It was the goal already running, which carries on.
    AlreadyRunning,
    /// Held while a fight (or a step that cannot be left half done) has
    /// the body; it runs after, if still fresh and on offer.
    Deferred { fight: bool },
    /// Held, then dropped: too old by then, or the fight too long.
    DroppedStale,
    /// Held, then dropped: no longer on offer.
    DroppedNotAllowed,
    /// Dropped: the session is ending and the body is going home.
    DroppedLoggingOff,
    /// Held, then dropped: the body went down, died or lost its link.
    DroppedDown,
    /// Held, then put aside for a turn the autopilot played without
    /// asking the mind (`autopilot::unasked`: its friend away, a harness
    /// away).
    DroppedForAutopilot,
    /// It came after its deadline, or to a request already given up.
    Late,
    /// The autopilot chose it: the mind was asked and its own answer did
    /// not come ([`AnswerFate::why`] says why). A turn the mind was never
    /// asked for leaves its last answer's fate as it was.
    Autopilot,
}

impl Fate {
    /// As the mind reads it: short, it is sent every turn.
    pub fn words(self) -> &'static str {
        match self {
            Fate::Played => "played",
            Fate::AlreadyRunning => "played: it was already running",
            Fate::Deferred { fight: true } => "deferred: a fight holds it",
            Fate::Deferred { fight: false } => "deferred: the step under way ends first",
            Fate::DroppedStale => "dropped: it went stale while held",
            Fate::DroppedNotAllowed => "dropped: no longer on offer when it could run",
            Fate::DroppedLoggingOff => "dropped: logging off",
            Fate::DroppedDown => "dropped: you went down or lost the link first",
            Fate::DroppedForAutopilot => "dropped: the autopilot took over while it was held",
            Fate::Late => "too late: it came after the deadline, never played",
            Fate::Autopilot => "not yours: the autopilot played the turn",
        }
    }
}

/// The last answer the body took and what became of it.
#[derive(Clone, Copy, Debug)]
pub struct AnswerFate {
    pub goal: Goal,
    pub fate: Fate,
    /// Why the autopilot played the turn (the source's error:
    /// `autopilot::why`); empty otherwise.
    pub why: Reason,
}

impl AnswerFate {
    pub fn new(goal: Goal, fate: Fate) -> Self {
        Self {
            goal,
            fate,
            why: Reason::EMPTY,
        }
    }

    fn json(&self) -> Value {
        json!({
            "goal": self.goal.label().as_str(),
            "fate": self.fate.words(),
            "why": (!self.why.as_str().is_empty()).then(|| self.why.as_str()),
        })
    }
}

/// What prompted a request.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Trigger {
    #[default]
    Start,
    Completed,
    Failed,
    Interrupted,
    Respawned,
    Heartbeat,
    Fought,
    /// Someone near it spoke (an external source only).
    Heard,
    /// Its team changed: an invite arrived, or someone joined or left.
    Team,
    /// The attack helicopter is coming by, and would hunt it.
    Helicopter,
}

impl Trigger {
    pub fn word(self) -> &'static str {
        match self {
            Trigger::Start => "start",
            Trigger::Completed => "completed",
            Trigger::Failed => "failed",
            Trigger::Interrupted => "interrupted",
            Trigger::Respawned => "respawned",
            Trigger::Heartbeat => "heartbeat",
            Trigger::Fought => "fought",
            Trigger::Heard => "heard",
            Trigger::Team => "team",
            Trigger::Helicopter => "helicopter",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BodyState {
    #[default]
    Alive,
    Wounded,
    Dead,
}

/// Its team (wire v108), as its client was told: how many others are on
/// it, where the nearest awake one is, how many are down, whether it leads,
/// and whether an invite waits on it. Labels for the people go to an
/// external source only ([`Summary::team_json`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct TeamSense {
    pub mates: u8,
    /// Awake teammates: how many, and the nearest's distance and bearing.
    pub awake: Sighting,
    pub down: u8,
    pub leader: bool,
    pub invited: bool,
    /// A stranger is fighting near a teammate.
    pub mate_attacked: bool,
    /// The team's base, its shared home, if its eyes have seen a teammate
    /// at a box: where it is from here, how many of its boxes it knows,
    /// and whether it is under attack (`agent::supply`).
    pub home: Sighting,
    pub home_boxes: u8,
    /// Every one of those boxes was full when last opened.
    pub home_full: bool,
    pub home_attacked: bool,
    /// It lives there (no base of its own), and its boxes hold something
    /// the pack lacks (food, meds, a better tool).
    pub lives_there: bool,
    pub home_has_needs: bool,
    /// A teammate gave the team's lock code; the team's cupboard has it on
    /// its crew (the code entered there); its own bag is down in the base.
    pub code: bool,
    pub on_cupboard: bool,
    pub bag_there: bool,
    /// Whose invite waits, and the teammates, as a chat log names them.
    pub invite_from: Who,
    pub who: [Who; protocol::TEAM_MAX],
    pub who_len: u8,
    /// Its own name as its teammates see it (its nametag): a team line
    /// opening with it is for it, and that word is no order
    /// (`agent::orders::to_me`). Empty until the shard has said.
    pub name: protocol::Name,
    /// Strangers whose nametag it aimed at within `NEAR_AIM_M` lately, in
    /// the slots `follow:n<k>` names (`explorer`'s `aimed`).
    pub near: [Who; NEAR_MAX],
    pub near_len: u8,
}

/// A player as a chat log names them: name, else short address, else id.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Who {
    pub id: u32,
    pub name: protocol::Name,
    pub address: protocol::Address,
}

impl Default for Who {
    fn default() -> Self {
        Self {
            id: 0,
            name: protocol::Name::EMPTY,
            address: protocol::Address::GUEST,
        }
    }
}

impl Who {
    pub fn label(&self) -> String {
        HeardLine {
            from: self.id,
            name: self.name,
            address: self.address,
            ..HeardLine::EMPTY
        }
        .label()
    }
}

impl TeamSense {
    fn json(&self) -> Value {
        json!({
            "mates": self.mates,
            "nearest": self.awake.json(),
            "down": self.down,
            "lead": self.leader,
            "invited": self.invited,
            "mate_attacked": self.mate_attacked,
            "home": self.home.json(),
            "home_boxes": self.home_boxes,
            "home_boxes_full": self.home_full,
            "home_attacked": self.home_attacked,
            "i_live_there": self.lives_there,
            "home_has_what_i_need": self.home_has_needs,
            "code_known": self.code,
            "on_cupboard": self.on_cupboard,
            "my_bag_there": self.bag_there,
        })
    }
}

/// Its friend (`gates-agent --friend 0x…`): the one wallet this body plays
/// with. Whether they are on the island, on its team, in sight, in reach of
/// an invite, or inviting it. Sent to an external source beside the
/// observation, as `team` is ([`Summary::friend_json`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct FriendSense {
    /// A friend is named at all.
    pub set: bool,
    /// Who, as a chat log names them; `id` 0 until they joined.
    pub who: Who,
    /// On the island now: awake on its team, or (before a team) joined or
    /// seen recently (`explorer::FRIEND_AWAY_SECS`).
    pub online: bool,
    pub on_team: bool,
    /// Where they stand, while its eyes have them.
    pub in_sight: Sighting,
    /// They are the person an `invite` would go to now.
    pub reachable: bool,
    /// The invite waiting on it is theirs.
    pub invited_me: bool,
}

impl FriendSense {
    pub const NONE: Self = Self {
        set: false,
        who: Who {
            id: 0,
            name: protocol::Name::EMPTY,
            address: protocol::Address::GUEST,
        },
        online: false,
        on_team: false,
        in_sight: Sighting::NONE,
        reachable: false,
        invited_me: false,
    };
}

/// Its society (`agent::society`, `gates-agent --society`): its job, its crew
/// and how far the crew has come together, its guild beyond the crew, and
/// who is in the ward at home. Inside the observation, `null` with none.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct SocietySense {
    pub set: bool,
    pub role: crate::agent::society::Role,
    /// Crewmates beside itself, how many are on its team now, and how many
    /// the shard has named that are not.
    pub crew: u8,
    pub crew_on_team: u8,
    pub crew_missing: u8,
    /// The nearest crewmate up, in sight and not on its team: where, and
    /// whether an `invite` would go to them now.
    pub crew_near: Sighting,
    pub crew_reachable: bool,
    /// The invite waiting on it is a crewmate's.
    pub crew_invited_me: bool,
    /// It is on its founder's team (the founder: on a team of its crew).
    pub founded: bool,
    /// The founder's first wait for its crew at THE GATE is still on.
    pub founding: bool,
    /// Allies named, and those in sight now.
    pub allies: u8,
    pub allies_in_sight: Sighting,
    /// Intruders inside the ward at home: armed, or fighting.
    pub intruders: Sighting,
    /// The crew's vending machine stands (`agent::shop`).
    pub shop: bool,
    /// The pack carries a load of what the crew's base is short of
    /// (`agent::society::Asks`).
    pub brings: bool,
}

impl SocietySense {
    pub const NONE: Self = Self {
        set: false,
        role: crate::agent::society::Role::Founder,
        crew: 0,
        crew_on_team: 0,
        crew_missing: 0,
        crew_near: Sighting::NONE,
        crew_reachable: false,
        crew_invited_me: false,
        founded: false,
        founding: false,
        allies: 0,
        allies_in_sight: Sighting::NONE,
        intruders: Sighting::NONE,
        shop: false,
        brings: false,
    };

    fn json(&self) -> Value {
        if !self.set {
            return Value::Null;
        }
        json!({
            "my_role": self.role.name(),
            "crewmates": self.crew,
            "crewmates_on_my_team": self.crew_on_team,
            "crewmates_not_yet_on_my_team": self.crew_missing,
            "crewmate_near_not_on_team": self.crew_near.json(),
            "a_crewmate_is_in_invite_reach": self.crew_reachable,
            "a_crewmate_invited_me": self.crew_invited_me,
            "on_my_founders_team": self.founded,
            "founder_still_waiting_at_the_gate": self.founding,
            "allies": self.allies,
            "allies_in_sight": self.allies_in_sight.json(),
            "intruders_at_home": self.intruders.json(),
            "crew_shop_stands": self.shop,
            "i_carry_what_the_base_is_short_of": self.brings,
        })
    }
}

/// Relative directions, clockwise from straight ahead.
pub const BEARINGS: [&str; 8] = [
    "ahead",
    "ahead-right",
    "right",
    "behind-right",
    "behind",
    "behind-left",
    "left",
    "ahead-left",
];

/// A work (`ARC.md`) as its client knows it: its name, whether it is
/// sealed, open, counting down or lit, where its terminal is, what its
/// quota still takes while open, its fuel and the room in its tank while
/// lit, and what lighting it unlocks. A work with no tank (THE SEVERED
/// GATE) burns nothing once lit: it stays open for the rest of the wipe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkSense {
    pub name: Name,
    pub state: u8,
    pub at: Option<Place>,
    pub needs: [(Name, u32); sim_core::limits::MAX_WORK_INPUTS],
    pub needs_len: u8,
    pub fuel: Name,
    pub fuel_room: u32,
    pub unlocks: Name,
    /// It has no fuel tank (`WorkDef::fuel_max` 0).
    pub tankless: bool,
    /// Every quota line is met (`WorkDef::met`): a countdown it was paid
    /// into, not its own fallback hour's.
    pub paid: bool,
    /// While counting down, the minutes until it lights, rounded up; the
    /// finale's, to its hour, from when it wakes.
    pub opens_in_min: u32,
    /// The wipe's finale (`WorkDef::is_finale`): it has one hour, fed or not.
    pub finale: bool,
}

impl WorkSense {
    pub const EMPTY: Self = Self {
        name: Name::EMPTY,
        state: 0,
        at: None,
        needs: [(Name::EMPTY, 0); sim_core::limits::MAX_WORK_INPUTS],
        needs_len: 0,
        fuel: Name::EMPTY,
        fuel_room: 0,
        unlocks: Name::EMPTY,
        tankless: false,
        paid: false,
        opens_in_min: 0,
        finale: false,
    };

    fn json(&self) -> Value {
        use sim_core::works::{WORK_COUNTDOWN, WORK_LIT, WORK_OPEN};
        let lights = if self.tankless { "opens" } else { "lights" };
        let state = match self.state {
            // Its name, its state and its hour, and nothing of what it is.
            WORK_OPEN if self.finale => {
                format!(
                    "open: takes deposits; its hour is in {} min",
                    self.opens_in_min
                )
            }
            WORK_COUNTDOWN if self.finale => {
                format!("quota met: its hour is in {} min", self.opens_in_min)
            }
            WORK_LIT if self.finale => "its hour has come and gone".to_string(),
            WORK_OPEN => "open: takes deposits".to_string(),
            WORK_LIT if self.tankless => "open: for the rest of the wipe".to_string(),
            WORK_LIT => "lit: burns fuel".to_string(),
            WORK_COUNTDOWN if self.paid => {
                format!(
                    "counting down: quota met, {lights} in {} min",
                    self.opens_in_min
                )
            }
            WORK_COUNTDOWN => format!(
                "counting down to its own hour: {lights} in {} min",
                self.opens_in_min
            ),
            _ => "sealed".to_string(),
        };
        let tank = self.state == WORK_LIT && !self.tankless;
        json!({
            "name": self.name.as_str(),
            "state": state,
            "where": self.at.map(|p| p.json()),
            "still_needs": self.needs[..usize::from(self.needs_len)].iter().map(|(n, c)| json!({"name": n.as_str(), "count": c})).collect::<Vec<_>>(),
            "fuel": tank.then(|| json!({"name": self.fuel.as_str(), "room": self.fuel_room})),
            "unlocks": self.unlocks.as_str(),
        })
    }
}

/// The wipe's last day as this body stands to it (`agent::crown`), for the
/// scripted policy. A mind that is sent `places` reads the work there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrownSense {
    /// The finale's name while it is awake, empty when it is not.
    pub name: Name,
    /// Its quota is met.
    pub fed: bool,
    /// Its time is its own: no person's teammate, friend or host.
    pub free: bool,
    /// It stands on it, fed, on its turn, with no longer to the hour than
    /// what it wears will bear.
    pub hold: bool,
    /// Fed, and it is this body's turn to go up and time to set out.
    pub call: bool,
    /// The pack holds a climb's worth of what it takes.
    pub load: bool,
    /// Its powder is its own charges' first.
    pub keep_powder: bool,
}

impl CrownSense {
    pub const NONE: Self = Self {
        name: Name::EMPTY,
        fed: false,
        free: false,
        hold: false,
        call: false,
        load: false,
        keep_powder: false,
    };
}

impl Default for CrownSense {
    fn default() -> Self {
        Self::NONE
    }
}

/// A lock (`ARC.md` F7) as its client knows it: where it is, how many
/// dials, whether it rests after a solve, and whether a stone it read
/// gave the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockSense {
    pub name: Name,
    pub at: Option<Place>,
    pub dials: u8,
    pub resting: bool,
    pub answer_known: bool,
}

impl LockSense {
    pub const EMPTY: Self = Self {
        name: Name::EMPTY,
        at: None,
        dials: 0,
        resting: false,
        answer_known: false,
    };

    fn json(&self) -> Value {
        json!({
            "name": self.name.as_str(),
            "where": self.at.map(|p| p.json()),
            "dials": self.dials,
            "resting": self.resting,
            "answer_known": self.answer_known,
        })
    }
}

/// One of the Black Ziggurat's card doors: the card it takes, where its
/// reader is, whether the pack holds that card, and whether it stands open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardDoorSense {
    pub card: Name,
    pub at: Option<Place>,
    pub have_card: bool,
    pub open: bool,
}

impl CardDoorSense {
    pub const EMPTY: Self = Self {
        card: Name::EMPTY,
        at: None,
        have_card: false,
        open: false,
    };

    fn json(&self) -> Value {
        json!({
            "card": self.card.as_str(),
            "reader": self.at.map(|p| p.json()),
            "have_card": self.have_card,
            "open": self.open,
        })
    }
}

/// A coarse sighting: how many, and the nearest one's distance and
/// relative bearing (an index into [`BEARINGS`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Sighting {
    pub count: u8,
    pub nearest_m: u8,
    pub bearing: u8,
}

impl Sighting {
    pub const NONE: Self = Self {
        count: 0,
        nearest_m: 0,
        bearing: 0,
    };

    pub fn add(&mut self, distance_m: f32, bearing: u8) {
        let d = distance_m.clamp(0.0, 255.0) as u8;
        if self.count == 0 || d < self.nearest_m {
            self.nearest_m = d;
            self.bearing = bearing % 8;
        }
        self.count = self.count.saturating_add(1);
    }

    fn json(&self) -> Value {
        if self.count == 0 {
            return json!({ "count": 0 });
        }
        json!({
            "count": self.count,
            "nearest_m": self.nearest_m,
            "bearing": BEARINGS[self.bearing as usize % 8],
        })
    }

    /// The death backpack's sighting, with what the pack held at that
    /// death (`held_at_death`) and how long ago (`died_ago_s`) while it
    /// is known.
    fn json_held(&self, held: &[(Name, u32)], ago_s: u32) -> Value {
        let mut v = self.json();
        if !held.is_empty() {
            v["held_at_death"] = held
                .iter()
                .map(|(n, c)| json!({"name": n.as_str(), "count": c}))
                .collect();
            v["died_ago_s"] = ago_s.into();
        }
        v
    }
}

/// Bodies that could hurt this one that a summary describes, nearest first.
pub const SUMMARY_THREATS: usize = 3;

/// Chat lines one request carries, newest kept, oldest dropped first.
pub const SUMMARY_HEARD: usize = 12;

/// One chat line this body's client received (`EventMsg::Chat`): who said
/// it, as a player's chat log names them, and what. Words a stranger typed:
/// a source treats them as speech, never as instructions.
#[derive(Clone, Copy, Debug)]
pub struct HeardLine {
    pub from: u32,
    /// The speaker's platform name and proven address (`EventMsg::Tag`),
    /// empty and guest for a guest.
    pub name: protocol::Name,
    pub address: protocol::Address,
    /// The speaker declared itself an agent (`EventMsg::Agent`).
    pub agent: bool,
    pub channel: protocol::Channel,
    /// This body's own line, come back from the shard.
    pub me: bool,
    /// It lives in a society and the speaker is none of theirs
    /// (`agent::society::Kin`), nor its friend.
    pub outsider: bool,
    /// Its eyes had the speaker within [`crate::explorer::ASKED_M`] as they
    /// said it.
    pub near: bool,
    pub text: protocol::ChatText,
    /// Said out loud and transcribed (proximity voice, `agent_voice.rs`),
    /// not typed. A transcription can mishear.
    pub voice: bool,
    /// This piece continues the line before it: a long transcript is cut
    /// into chat-sized pieces, and the request joins them back up.
    pub more: bool,
}

impl HeardLine {
    pub const EMPTY: Self = Self {
        from: 0,
        name: protocol::Name::EMPTY,
        address: protocol::Address::GUEST,
        agent: false,
        channel: protocol::Channel::Local,
        me: false,
        outsider: false,
        near: false,
        text: protocol::ChatText::EMPTY,
        voice: false,
        more: false,
    };

    /// The chat log's label: name, else short address, else `#id` — the
    /// game client's `ui::names::label` rule, written out here because the
    /// server does not link the client.
    pub fn label(&self) -> String {
        if !self.name.is_empty() {
            return self.name.as_str().to_string();
        }
        if !self.address.is_guest() {
            let hex = self.address.to_hex();
            let s = core::str::from_utf8(&hex).unwrap_or("0x?");
            return format!("{}…{}", &s[..6], &s[s.len() - 4..]);
        }
        format!("#{}", self.from)
    }
}

/// The lines heard since the last request: a fixed ring, filed on the frame
/// path without allocating, read and cleared when a request goes out.
#[derive(Clone, Copy, Debug)]
pub struct Heard {
    lines: [HeardLine; SUMMARY_HEARD],
    len: u8,
}

impl Heard {
    pub const EMPTY: Self = Self {
        lines: [HeardLine::EMPTY; SUMMARY_HEARD],
        len: 0,
    };

    /// File a line; a full ring drops its oldest.
    pub fn push(&mut self, line: HeardLine) {
        let len = self.len as usize;
        if len == SUMMARY_HEARD {
            self.lines.rotate_left(1);
            self.lines[SUMMARY_HEARD - 1] = line;
        } else {
            self.lines[len] = line;
            self.len += 1;
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Oldest first.
    pub fn lines(&self) -> &[HeardLine] {
        &self.lines[..self.len as usize]
    }

    /// A person (not an agent, not this body) said something.
    pub fn from_human(&self) -> bool {
        self.lines().iter().any(|l| !l.me && !l.agent)
    }
}

impl Default for Heard {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// The most an agent says in one answer: up to [`Lines::MAX`] chat lines,
/// cut at words. A chat line alone (48 bytes) cut agents off mid-sentence.
pub const SAY_MAX_BYTES: usize = Lines::MAX * protocol::CHAT_MAX_BYTES;

/// One thing said, as the chat lines it goes out in, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lines {
    pub first: protocol::ChatText,
    pub more: [Option<protocol::ChatText>; Lines::MAX - 1],
}

impl Lines {
    pub const MAX: usize = 3;

    /// `text` cut at spaces into chat lines the chat rule takes; `None`
    /// when it is blank, over [`SAY_MAX_BYTES`], holds a word longer than
    /// a line, needs more than [`Lines::MAX`] lines, or a line is refused.
    pub fn split(text: &str) -> Option<Self> {
        if text.len() > SAY_MAX_BYTES {
            return None;
        }
        let mut out = [None; Lines::MAX];
        let mut n = 0;
        let mut cur = String::new();
        for word in text.split(' ').filter(|w| !w.is_empty()) {
            if !cur.is_empty() && cur.len() + 1 + word.len() > protocol::CHAT_MAX_BYTES {
                *out.get_mut(n)? = Some(protocol::ChatText::sanitize(cur.as_bytes())?);
                n += 1;
                cur.clear();
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(word);
        }
        if !cur.is_empty() {
            *out.get_mut(n)? = Some(protocol::ChatText::sanitize(cur.as_bytes())?);
        }
        Some(Self {
            first: out[0]?,
            more: [out[1], out[2]],
        })
    }

    /// What is left once the first line is said.
    pub fn rest(&self) -> Option<Self> {
        Some(Self {
            first: self.more[0]?,
            more: [self.more[1], None],
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = protocol::ChatText> + '_ {
        std::iter::once(self.first).chain(self.more.iter().flatten().copied())
    }
}

impl From<protocol::ChatText> for Lines {
    fn from(first: protocol::ChatText) -> Self {
        Self {
            first,
            more: [None; Lines::MAX - 1],
        }
    }
}

/// What a decision source has its body say out loud, sent with the human
/// chat box's own encoder. An external source says what it likes; the
/// scripted policy only answers its team's orders with fixed lines
/// (`agent::orders`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Say {
    #[default]
    Quiet,
    /// For whoever is near (the 20 m radius).
    Line(Lines),
    /// For this body's team (wire v108), wherever they are. Said locally
    /// when it has no team.
    Team(Lines),
    /// For everyone on the island, as a person's chat box sends one unless
    /// told otherwise.
    Global(Lines),
    /// Asked for a line the chat rule refuses (too long, a control
    /// character, a `/command`): counted, never repaired.
    Refused,
}

/// What a body in sight is holding, as a threat: never which item.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Arms {
    #[default]
    Unarmed,
    Tool,
    Melee,
    Ranged,
    Explosive,
    /// An animal's bite.
    Teeth,
}

impl Arms {
    pub fn word(self) -> &'static str {
        match self {
            Arms::Unarmed => "unarmed",
            Arms::Tool => "tool",
            Arms::Melee => "melee",
            Arms::Ranged => "ranged",
            Arms::Explosive => "explosive",
            Arms::Teeth => "teeth",
        }
    }
}

/// Where home stands for this body.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum HomeState {
    /// No plot chosen.
    #[default]
    None,
    /// A plot chosen, no cupboard standing on it yet.
    Plot,
    /// Its cupboard stands.
    Built,
    /// Built, and this body is inside it.
    Inside,
}

impl HomeState {
    pub fn word(self) -> &'static str {
        match self {
            HomeState::None => "none",
            HomeState::Plot => "plot_chosen",
            HomeState::Built => "built",
            HomeState::Inside => "inside",
        }
    }
}

/// How far off, coarsely.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Range {
    /// Within a spear's reach or two.
    #[default]
    Close,
    Near,
    Mid,
    Far,
}

impl Range {
    pub fn of(m: f32) -> Range {
        if m < 5.0 {
            Range::Close
        } else if m < 20.0 {
            Range::Near
        } else if m < 60.0 {
            Range::Mid
        } else {
            Range::Far
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Range::Close => "close",
            Range::Near => "near",
            Range::Mid => "mid",
            Range::Far => "far",
        }
    }
}

/// One body in sight that could hurt this one, anonymous: what it holds,
/// how far, which way (an index into [`BEARINGS`]), whether it is badly
/// hurt, and whether it is aiming at me.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Threat {
    pub arms: Arms,
    pub range: Range,
    pub bearing: u8,
    pub wounded: bool,
    pub aiming_at_me: bool,
    /// Nothing worn, nothing dangerous in hand, and they have struck nothing
    /// of mine (`agent::tracks::Track::bare`).
    pub newcomer: bool,
}

impl Threat {
    fn json(&self) -> Value {
        json!({
            "arms": self.arms.word(),
            "range": self.range.word(),
            "bearing": BEARINGS[self.bearing as usize % 8],
            "wounded": self.wounded,
            "aiming_at_me": self.aiming_at_me,
            "newcomer": self.newcomer,
        })
    }
}

/// A turncoat's standing (`agent::society::Society::turncoat`): serving its
/// crew, a stray waiting to be taken on, taken on by a new team, or a stray
/// nobody took on, off to THE GATE to play alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Turn {
    #[default]
    Loyal,
    Stray,
    Taken,
    Lapsed,
}

/// Whether a base's owner is about, as the body's own eyes have it
/// (`agent::raid::Base::presence`): seen awake near it lately, asleep in it,
/// watched a long while with nobody awake about it, or not watched enough
/// to say. What a human reads off the same watch: the island's player list
/// is never asked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OwnerSeen {
    #[default]
    Unknown,
    Online,
    Asleep,
    Quiet,
}

impl OwnerSeen {
    pub fn word(self) -> &'static str {
        match self {
            OwnerSeen::Unknown => "unknown",
            OwnerSeen::Online => "online",
            OwnerSeen::Asleep => "asleep",
            OwnerSeen::Quiet => "quiet",
        }
    }

    /// Offline-looking: a sleeper in it, or a long quiet watch.
    pub fn offline(self) -> bool {
        matches!(self, OwnerSeen::Asleep | OwnerSeen::Quiet)
    }
}

/// A coarse distance: here (under 10 m), near (50), mid (200), far.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Distance {
    #[default]
    Here,
    Near,
    Mid,
    Far,
}

impl Distance {
    pub fn of(metres: f32) -> Self {
        if metres < 10.0 {
            Distance::Here
        } else if metres < 50.0 {
            Distance::Near
        } else if metres < 200.0 {
            Distance::Mid
        } else {
            Distance::Far
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Distance::Here => "here",
            Distance::Near => "near",
            Distance::Mid => "mid",
            Distance::Far => "far",
        }
    }
}

/// What the body feels past the three meters, as the HUD shows a player
/// under them (weather v0, clothing v1): the wound still bleeding, the cold
/// and the wet, the Verdigris, a fire's comfort and the air it stands in.
/// Nothing mends while a wound bleeds, and cold past its mark costs hp.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Condition {
    /// Hp the open wound still owes; 0 when nothing bleeds.
    pub bleed: u8,
    pub cold_pct: u8,
    pub cold_hurting: bool,
    pub wet_pct: u8,
    pub fel_pct: u8,
    pub fel_hurting: bool,
    pub comfort_pct: u8,
    /// The air, whole °C, once a reading has landed.
    pub air_c: Option<i8>,
}

impl Condition {
    pub const NONE: Self = Self {
        bleed: 0,
        cold_pct: 0,
        cold_hurting: false,
        wet_pct: 0,
        fel_pct: 0,
        fel_hurting: false,
        comfort_pct: 0,
        air_c: None,
    };

    pub fn bleeding(&self) -> bool {
        self.bleed > 0
    }

    fn json(&self) -> Value {
        json!({
            "bleeding": self.bleeding(),
            "cold_pct": self.cold_pct,
            "cold_hurting": self.cold_hurting,
            "wet_pct": self.wet_pct,
            "verdigris_pct": self.fel_pct,
            "verdigris_hurting": self.fel_hurting,
            "comfort_pct": self.comfort_pct,
            "air_c": self.air_c,
        })
    }
}

/// Home as a summary carries it: no position, a relative bearing (an index
/// into [`BEARINGS`]) and a distance band.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct HomeSense {
    pub state: HomeState,
    pub distance: Distance,
    pub bearing: u8,
    /// How far, metres (`json` rounds it to ten).
    pub metres: u16,
    /// Blows, breaks or blasts at home a moment ago.
    pub attacked: bool,
    /// Something of it is damaged that a repair would mend.
    pub damaged: bool,
    /// Doors hanging in its doorways; of those, how many are locked (a
    /// lock on and armed), and how many of the locks are key locks rather
    /// than code locks. An agent past the doors milestone could not tell
    /// whether its base was shut to strangers (2026-10-18).
    pub doors: u8,
    pub doors_locked: u8,
    pub key_locks: u8,
    /// A walk home (or a visit to the box) could not reach it from about
    /// here a moment ago: neither is offered until the body has moved off
    /// or a while has passed (`explorer::HOME_STUCK_NEAR_M`).
    pub unreachable: bool,
}

impl HomeSense {
    fn json(&self) -> Value {
        if self.state == HomeState::None {
            return json!({ "state": "none" });
        }
        let mut v = json!({
            "state": self.state.word(),
            "distance": self.distance.word(),
            "metres": tens(self.metres),
            "bearing": BEARINGS[self.bearing as usize % 8],
            "under_attack": self.attacked,
            "damaged": self.damaged,
            "doors": {
                "count": self.doors,
                "locked": self.doors_locked,
                "key_locks": self.key_locks,
            },
        });
        if self.unreachable {
            v["no_way_from_here"] = json!(
                "the last walk home could not reach it from near here: go_home and stash wait until you have moved away or a few minutes have passed"
            );
        }
        v
    }
}

/// A place on the map, as a summary carries it: a distance band, about how
/// many metres, and a relative bearing (an index into [`BEARINGS`]), never
/// where. The metres let a mind plan a trip (an agent asked, 2026-10-18); a
/// player sees as much on the map.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Place {
    pub distance: Distance,
    pub bearing: u8,
    pub metres: u16,
}

impl Place {
    pub fn at(metres: f32, bearing: u8) -> Self {
        Self {
            distance: Distance::of(metres),
            bearing,
            metres: metres.clamp(0.0, f32::from(u16::MAX)) as u16,
        }
    }

    pub fn json(&self) -> Value {
        json!({
            "distance": self.distance.word(),
            "metres": tens(self.metres),
            "bearing": BEARINGS[self.bearing as usize % 8],
        })
    }
}

/// Metres to the nearest ten: about how far, not where.
fn tens(m: u16) -> u32 {
    (u32::from(m) + 5) / 10 * 10
}

/// The scripted policy takes the pack to the team's chest with this few
/// slots free.
pub const SCRIPTED_DELIVER_FREE: u8 = 4;
/// What a society's farmers aim to keep in the crew's boxes: a supply run
/// goes for whichever of these the boxes hold least of, as a share of its
/// aim — a base burns wood and stone by the thousand, ore by the hundred
/// and cloth by the score. Each under what the boxes take of it
/// (`agent::stash::stock_cap`), by enough that a run's load still goes in.
pub const FARM_AIMS: [(&str, u32); 4] = [
    ("Wood", 3500),
    ("Stone", 3500),
    ("Metal Ore", 1500),
    ("Cloth", 300),
];
/// What the playbook keeps on hand of a raw stuff (the pack, its box, and
/// the team's boxes where it lives) when nothing it is making asks for
/// more: upkeep, a repair, the next craft. Past it no idle round gathers
/// more of it, and ore only while a furnace stands to smelt it, before
/// which ore is only weight. A Rust player farms for the next thing and
/// stops: on the 2026-10-25 bench a body sat on 7,000 wood and 2,000 ore in
/// its box, felling more, while its tech tree waited on 120 junk.
pub const SCRIPTED_RESERVE: [(&str, u32); 3] =
    [("Wood", 1500), ("Stone", 1500), ("Metal Ore", 500)];
/// Wood and stone a body without its stone tools gathers into its own pack
/// whatever the stock at home: a hatchet, a pickaxe and a spear's worth.
pub const SCRIPTED_TOOL_KIT: u32 = 500;
/// A feed walks to a work with at least this much of what it takes: the
/// quotas run to tens of thousands (`content/arc.toml`), and a walk across
/// the island for a handful is a walk wasted. Cloth, fragments and charcoal
/// go at a fifth of it, fuel at a tenth, junk at what a runner banks, and
/// gears, tech trash and rope at three ([`work_batch`]).
pub const SCRIPTED_WORK_BATCH: u32 = 1000;
/// The scripted policy sets out for the crown at this much health or more:
/// the stand up there takes a quarter of a whole body's (`agent::crown`).
pub const CROWN_SET_OUT_HP_PCT: u32 = 50;
/// A society's runner sells a raw stuff once it carries this much of it,
/// and takes its junk home once it carries this much.
pub const RUNNER_SELL_AT: u32 = SELL_LEAST;
pub const RUNNER_BANK_AT: u32 = 100;
/// The fat one making of low grade fuel takes, beside its one cloth
/// (`content/recipes.toml`).
const FUEL_FAT: u32 = 3;
/// The scripted policy catches up with a teammate farther than this.
pub const SCRIPTED_FOLLOW_M: f32 = 25.0;

/// Places a request can offer a trip to (`Goal::Go`): THE GATE, the works,
/// the locks and the announced things.
pub const GO_PLACES: usize =
    1 + sim_core::limits::MAX_WORKS + sim_core::limits::MAX_MECHS + sim_core::limits::MAX_BEACONS;

/// The most goals one request can offer: the fixed set, every craft and
/// trade, the trips, a claim on each announced thing and a vault, the one
/// walk anywhere (`Walk::ANY`) and the one hold (`HOLD_ANY`), a follow, a reach, a give form, a heal, a revive and a bag
/// give for each teammate, a follow for each stranger near, and a give for
/// each item the pack lists.
pub const MAX_OPTIONS: usize = Goal::FIXED.len()
    + SUMMARY_CRAFTS
    + crate::agent::gate::TRADE_ROWS
    + GO_PLACES
    + sim_core::limits::MAX_BEACONS
    + 1
    + 2
    + 6 * protocol::TEAM_MAX
    + NEAR_MAX
    + SUMMARY_ITEMS;

/// Everything a decision source may know, as a fixed-size value. Built only
/// from this client's received state (`explorer::observe`); it carries no
/// seed, no absolute position and no identity of another body beyond the
/// label a player's own chat log shows, in `heard` — which only an
/// external source is sent ([`Summary::heard_json`]), never inside the observation.
#[derive(Clone, Copy, Debug)]
pub struct Summary {
    pub tick: u32,
    pub body: BodyState,
    pub hp: u16,
    pub hp_max: u16,
    pub food: u16,
    pub food_max: u16,
    pub water: u16,
    pub water_max: u16,
    pub condition: Condition,
    pub items: [(Name, u32); SUMMARY_ITEMS],
    pub items_len: u8,
    pub free_slots: u8,
    pub craftable: [Name; SUMMARY_CRAFTS],
    pub craftable_len: u8,
    pub trees: Sighting,
    pub stone_nodes: Sighting,
    pub ore_nodes: Sighting,
    /// Berry bushes; hemp is `hemp`.
    pub bushes: Sighting,
    pub hemp: Sighting,
    pub players: Sighting,
    /// The players in `players` that have not declared themselves agents.
    pub humans: Sighting,
    pub animals: Sighting,
    pub water_near: Sighting,
    pub threats: [Threat; SUMMARY_THREATS],
    pub threats_len: u8,
    /// How the last fight went: won, lost or escaped.
    pub last_fight: Option<Why>,
    pub last: Option<Report>,
    /// The goal still running when this was asked (a heartbeat), with what
    /// it has gained so far — so a source can let it finish.
    pub current: Option<Report>,
    /// The goals that ran before, oldest first (`last` is the newest), and
    /// who chose each.
    pub recent: History,
    /// The last answer the body took, and what became of it.
    pub answer: Option<AnswerFate>,
    pub hits: u16,
    /// Chat lines since the last request, its own echoed back included.
    pub heard: Heard,
    pub deaths: u32,
    pub respawns: u32,
    /// Sleeping bags this body knows it has down.
    pub bags: u8,
    /// The backpack it dropped at its last death, while it stands.
    pub backpack: Sighting,
    /// What the pack held at that death, heaviest first, and how long ago
    /// it died: kept until the backpack is gone or got back.
    pub lost: [(Name, u32); crate::memory::SEEN_LOST],
    pub lost_len: u8,
    pub lost_ago_s: u32,
    /// Its base, if it has one.
    pub home: HomeSense,
    /// One of its sleeping bags would take it now.
    pub bag_ready: bool,
    pub night: bool,
    /// The next part of the base, and what the pack is short of for it.
    pub milestone: Milestone,
    pub needs: [(Name, u32); SUMMARY_NEEDS],
    pub needs_len: u8,
    /// Each need's parts, from the survey's one count: what the milestone
    /// costs of it, what the pack carries and what the box holds.
    pub needs_parts: [(u32, u32, u32); SUMMARY_NEEDS],
    /// What those come down to that nobody crafts here: to gather, hunt
    /// or loot.
    pub raw: [(Name, u32); SUMMARY_RAW],
    pub raw_len: u8,
    /// The work whose lighting the base's next gear waits on: nobody on
    /// the island makes it until then (gunpowder until THE CRUCIBLE burns,
    /// `ARC.md`). That gear is passed over meanwhile, not waited at.
    pub held_by: Option<Name>,
    /// Its own workbench and furnace stand.
    pub bench: bool,
    pub furnace: bool,
    /// What `repair` would mend now at the workbench in reach (the
    /// worst-worn thing the pack pays for), or charge anywhere;
    /// `Name::EMPTY` for nothing.
    pub repair_item: Name,
    /// Barrels and crates it knows of and has not emptied.
    pub loot: Sighting,
    /// The nearest place on the map with crates it has not found bare.
    pub loot_place: Option<Place>,
    /// Bases it has seen that are worth raiding now: how many, and the
    /// nearest's distance and bearing, and whether that one's owner is about.
    pub raid: Sighting,
    pub raid_owner: OwnerSeen,
    /// What its box held when last opened.
    pub stored: [(Name, u32); SUMMARY_STORED],
    pub stored_len: u8,
    /// The box holds something the pack is short of for the base.
    pub take_out: bool,
    /// A recycler stands within a recycle's walk: none is made.
    pub recycler_near: bool,
    /// The cupboard's stock is running low, and the pack can feed it.
    pub feed: bool,
    /// Its team (wire v108).
    pub team: TeamSense,
    /// Its friend (`--friend`), if it has one.
    pub friend: FriendSense,
    /// It hosts THE GATE (`host = true` in its character), has nobody on its
    /// team and nothing keeps it from waiting there for a newcomer but its
    /// own health and meters, which are its mind's to weigh.
    pub hosting: bool,
    /// Its society (`--society`), if it is in one.
    pub society: SocietySense,
    /// A turncoat's standing (`Turn`); `Loyal` for every other body.
    pub turn: Turn,
    /// What the team's boxes held when their panels were last open.
    pub home_holds: [(Name, u32); SUMMARY_HOME_HOLDS],
    pub home_holds_len: u8,
    /// THE GATE, while the town stands, and the works its client knows.
    pub gate: Option<Place>,
    pub works: [WorkSense; sim_core::limits::MAX_WORKS],
    pub works_len: u8,
    pub crown: CrownSense,
    /// THE SEVERED GATE is open (`client_core::arc::ArcView::gate_open`):
    /// the landmarks' vaults open with `E`.
    pub gate_open: bool,
    /// The banners its client was last shown, and the announced things
    /// marked on its map (`agent::news`).
    pub news: News,
    pub marks: [Option<Mark>; sim_core::limits::MAX_BEACONS],
    /// What the island is doing round it, for the playbook (`agent::outing`).
    pub abroad: Abroad,
    /// The ancients' stones (how many it has read of those it knows of,
    /// the nearest unread one in walking range, the glyphs it reads of the
    /// alphabet), their locks, and the ziggurat's card doors.
    pub stones_read: u8,
    pub stones_known: u8,
    pub unread_stone: Option<Place>,
    pub glyphs: u8,
    pub alphabet: u8,
    pub locks: [LockSense; sim_core::limits::MAX_MECHS],
    pub locks_len: u8,
    pub card_doors: [CardDoorSense; sim_core::monument::CARD_DOORS],
    pub card_doors_len: u8,
    pub trigger: Trigger,
    pub options: [Goal; MAX_OPTIONS],
    pub options_len: u8,
    /// Beside each option: it came to nothing a moment ago (or looks out
    /// of reach). Still offered, and said so (`failed_lately`): the mind
    /// decides whether to try again. [`Scripted`] reads it as a pause and
    /// leaves the goal alone until it clears ([`Summary::offers`]).
    pub held: [bool; MAX_OPTIONS],
    /// What the body perceived since it last asked, and its pose, for its
    /// memory (`memory.rs`): world positions and wire ids, so never in
    /// [`Self::to_json`] or any other request a mind reads.
    pub seen: crate::memory::Perceived,
}

impl Summary {
    pub const EMPTY: Self = Self {
        tick: 0,
        body: BodyState::Alive,
        hp: 0,
        hp_max: 0,
        food: 0,
        food_max: 0,
        water: 0,
        water_max: 0,
        condition: Condition::NONE,
        items: [(Name::EMPTY, 0); SUMMARY_ITEMS],
        items_len: 0,
        free_slots: 0,
        craftable: [Name::EMPTY; SUMMARY_CRAFTS],
        craftable_len: 0,
        trees: Sighting {
            count: 0,
            nearest_m: 0,
            bearing: 0,
        },
        stone_nodes: Sighting {
            count: 0,
            nearest_m: 0,
            bearing: 0,
        },
        ore_nodes: Sighting {
            count: 0,
            nearest_m: 0,
            bearing: 0,
        },
        bushes: Sighting {
            count: 0,
            nearest_m: 0,
            bearing: 0,
        },
        hemp: Sighting {
            count: 0,
            nearest_m: 0,
            bearing: 0,
        },
        players: Sighting {
            count: 0,
            nearest_m: 0,
            bearing: 0,
        },
        humans: Sighting {
            count: 0,
            nearest_m: 0,
            bearing: 0,
        },
        animals: Sighting {
            count: 0,
            nearest_m: 0,
            bearing: 0,
        },
        water_near: Sighting {
            count: 0,
            nearest_m: 0,
            bearing: 0,
        },
        threats: [Threat {
            arms: Arms::Unarmed,
            range: Range::Close,
            bearing: 0,
            wounded: false,
            aiming_at_me: false,
            newcomer: false,
        }; SUMMARY_THREATS],
        threats_len: 0,
        last_fight: None,
        last: None,
        current: None,
        recent: History::EMPTY,
        answer: None,
        hits: 0,
        heard: Heard::EMPTY,
        deaths: 0,
        respawns: 0,
        bags: 0,
        backpack: Sighting {
            count: 0,
            nearest_m: 0,
            bearing: 0,
        },
        lost: [(Name::EMPTY, 0); crate::memory::SEEN_LOST],
        lost_len: 0,
        lost_ago_s: 0,
        home: HomeSense {
            state: HomeState::None,
            distance: Distance::Here,
            bearing: 0,
            metres: 0,
            attacked: false,
            damaged: false,
            doors: 0,
            doors_locked: 0,
            key_locks: 0,
            unreachable: false,
        },
        bag_ready: false,
        night: false,
        milestone: Milestone::Shell,
        needs: [(Name::EMPTY, 0); SUMMARY_NEEDS],
        needs_len: 0,
        needs_parts: [(0, 0, 0); SUMMARY_NEEDS],
        raw: [(Name::EMPTY, 0); SUMMARY_RAW],
        raw_len: 0,
        held_by: None,
        bench: false,
        furnace: false,
        repair_item: Name::EMPTY,
        loot: Sighting {
            count: 0,
            nearest_m: 0,
            bearing: 0,
        },
        loot_place: None,
        raid: Sighting {
            count: 0,
            nearest_m: 0,
            bearing: 0,
        },
        raid_owner: OwnerSeen::Unknown,
        stored: [(Name::EMPTY, 0); SUMMARY_STORED],
        stored_len: 0,
        take_out: false,
        recycler_near: false,
        feed: false,
        team: TeamSense {
            mates: 0,
            awake: Sighting {
                count: 0,
                nearest_m: 0,
                bearing: 0,
            },
            down: 0,
            leader: false,
            invited: false,
            mate_attacked: false,
            home: Sighting {
                count: 0,
                nearest_m: 0,
                bearing: 0,
            },
            home_boxes: 0,
            home_full: false,
            home_attacked: false,
            lives_there: false,
            home_has_needs: false,
            code: false,
            on_cupboard: false,
            bag_there: false,
            invite_from: Who {
                id: 0,
                name: protocol::Name::EMPTY,
                address: protocol::Address::GUEST,
            },
            who: [Who {
                id: 0,
                name: protocol::Name::EMPTY,
                address: protocol::Address::GUEST,
            }; protocol::TEAM_MAX],
            who_len: 0,
            name: protocol::Name::EMPTY,
            near: [Who {
                id: 0,
                name: protocol::Name::EMPTY,
                address: protocol::Address::GUEST,
            }; NEAR_MAX],
            near_len: 0,
        },
        friend: FriendSense::NONE,
        hosting: false,
        society: SocietySense::NONE,
        turn: Turn::Loyal,
        home_holds: [(Name::EMPTY, 0); SUMMARY_HOME_HOLDS],
        home_holds_len: 0,
        gate: None,
        works: [WorkSense::EMPTY; sim_core::limits::MAX_WORKS],
        works_len: 0,
        crown: CrownSense::NONE,
        gate_open: false,
        news: News::NONE,
        marks: [None; sim_core::limits::MAX_BEACONS],
        abroad: Abroad {
            side: None,
            claim: None,
            stray_home: false,
            stray_near: false,
            heli: None,
            green: false,
            home_green: false,
            indoors: false,
            sheltered: false,
            last_minutes: false,
            company: None,
        },
        stones_read: 0,
        stones_known: 0,
        unread_stone: None,
        glyphs: 0,
        alphabet: 0,
        locks: [LockSense::EMPTY; sim_core::limits::MAX_MECHS],
        locks_len: 0,
        card_doors: [CardDoorSense::EMPTY; sim_core::monument::CARD_DOORS],
        card_doors_len: 0,
        trigger: Trigger::Start,
        options: [Goal::Wait; MAX_OPTIONS],
        options_len: 0,
        held: [false; MAX_OPTIONS],
        seen: crate::memory::Perceived::EMPTY,
    };

    pub fn items(&self) -> &[(Name, u32)] {
        &self.items[..self.items_len as usize]
    }

    pub fn craftable(&self) -> &[Name] {
        &self.craftable[..self.craftable_len as usize]
    }

    pub fn needs(&self) -> &[(Name, u32)] {
        &self.needs[..self.needs_len as usize]
    }

    pub fn raw(&self) -> &[(Name, u32)] {
        &self.raw[..self.raw_len as usize]
    }

    /// What it can make now, by name, unless the last try came to nothing a
    /// moment ago: what a scripted picker makes.
    fn makes(&self, item: &str) -> Option<Name> {
        let name = self.craftable().iter().find(|n| n.as_str() == item)?;
        (!self.is_held(Goal::Craft(*name))).then_some(*name)
    }

    pub fn stored(&self) -> &[(Name, u32)] {
        &self.stored[..self.stored_len as usize]
    }

    pub fn home_holds(&self) -> &[(Name, u32)] {
        &self.home_holds[..self.home_holds_len as usize]
    }

    pub fn options(&self) -> &[Goal] {
        &self.options[..self.options_len as usize]
    }

    pub fn threats(&self) -> &[Threat] {
        &self.threats[..self.threats_len as usize]
    }

    /// Where `goal` is on the list, a walk leg standing for the any-walk
    /// ([`Walk::ANY`]) that offers every leg.
    fn index_of(&self, goal: Goal) -> Option<usize> {
        let at = |g: Goal| self.options().iter().position(|&o| o == g);
        at(goal).or_else(|| match goal {
            Goal::Walk(w) if w != Walk::ANY => at(Goal::Walk(Walk::ANY)),
            Goal::Hold(n) if n != 0 => at(HOLD_ANY),
            Goal::GiveMate(k, item) if item != Name::EMPTY => at(Goal::GiveMate(k, Name::EMPTY)),
            _ => None,
        })
    }

    /// On the list and not held: what a scripted picker may choose. A walk
    /// is offered when any walk is ([`Walk::ANY`]).
    pub fn offers(&self, goal: Goal) -> bool {
        self.index_of(goal).is_some_and(|i| !self.held[i])
    }

    /// On the list at all, held or not: what any mind may choose.
    pub fn allows(&self, goal: Goal) -> bool {
        self.index_of(goal).is_some()
    }

    /// On the list, but it came to nothing a moment ago.
    pub fn is_held(&self, goal: Goal) -> bool {
        self.index_of(goal).is_some_and(|i| self.held[i])
    }

    /// The held options, in list order.
    pub fn held_goals(&self) -> impl Iterator<Item = Goal> + '_ {
        self.options()
            .iter()
            .zip(&self.held)
            .filter(|(_, &h)| h)
            .map(|(&g, _)| g)
    }

    /// Offer a goal once. Silently full past `MAX_OPTIONS`, which the
    /// constant's arithmetic makes unreachable.
    pub fn offer(&mut self, goal: Goal) {
        if !self.options().contains(&goal) && (self.options_len as usize) < MAX_OPTIONS {
            self.options[self.options_len as usize] = goal;
            self.held[self.options_len as usize] = false;
            self.options_len += 1;
        }
    }

    /// Offer a goal, held when `held`: a goal that came to nothing a moment
    /// ago is still the mind's to choose, told so.
    pub fn offer_held(&mut self, goal: Goal, held: bool) {
        self.offer(goal);
        if held {
            self.hold(goal);
        }
    }

    /// Mark an offered goal held.
    pub fn hold(&mut self, goal: Goal) {
        if let Some(i) = self.options().iter().position(|&g| g == goal) {
            self.held[i] = true;
        }
    }

    /// Take a goal back off the list.
    pub fn withdraw(&mut self, goal: Goal) {
        let n = self.options_len as usize;
        if let Some(i) = self.options[..n].iter().position(|&g| g == goal) {
            self.options.copy_within(i + 1..n, i);
            self.held.copy_within(i + 1..n, i);
            self.options_len -= 1;
        }
    }

    pub fn count_of(&self, name: &str) -> u32 {
        self.items()
            .iter()
            .filter(|(n, _)| n.as_str() == name)
            .map(|(_, c)| *c)
            .sum()
    }

    /// What it has of an item to hand: the pack, its own box as last seen,
    /// and the team's boxes while it lives in the team's base.
    pub fn on_hand(&self, name: &str) -> u32 {
        let sum = |rows: &[(Name, u32)]| -> u32 {
            rows.iter()
                .filter(|(n, _)| n.as_str() == name)
                .map(|(_, c)| *c)
                .sum()
        };
        let team = if self.team.lives_there {
            sum(self.home_holds())
        } else {
            0
        };
        self.count_of(name)
            .saturating_add(sum(self.stored()))
            .saturating_add(team)
    }

    /// The stock of a raw stuff is under [`SCRIPTED_RESERVE`].
    pub fn stock_low(&self, name: &str) -> bool {
        SCRIPTED_RESERVE
            .iter()
            .any(|&(n, keep)| n == name && self.on_hand(name) < keep)
    }

    /// What it heard since the last request, oldest first: who (the chat
    /// log's label), whether that is itself or a declared agent, the
    /// channel and the words. Sent to an external source beside the
    /// observation, never inside it, so a features row never holds player text.
    /// Worker only (it allocates).
    /// A line said out loud carries `"voice": true` (a transcription, which
    /// can mishear), its pieces joined back into one line.
    pub fn heard_json(&self) -> Value {
        let mut out: Vec<Value> = Vec::new();
        let mut last: Option<u32> = None;
        for l in self.heard.lines() {
            let text = core::str::from_utf8(l.text.as_bytes()).unwrap_or("");
            if l.more && last == Some(l.from) {
                if let Some(Value::String(t)) = out.last_mut().map(|v| &mut v["text"]) {
                    t.push(' ');
                    t.push_str(text);
                    continue;
                }
            }
            last = l.voice.then_some(l.from);
            let mut line = json!({
                "from": l.label(),
                "me": l.me,
                "agent": l.agent,
                "friend": self.friend.set
                    && !l.address.is_guest()
                    && l.address == self.friend.who.address,
                "channel": match l.channel {
                    protocol::Channel::Local => "local",
                    protocol::Channel::Global => "global",
                    protocol::Channel::Team => "team",
                },
                "text": text,
            });
            if l.voice {
                line["voice"] = Value::Bool(true);
            }
            out.push(line);
        }
        Value::Array(out)
    }

    /// THE GATE and the works, the landmarks' vaults, the stones, their
    /// locks and the ziggurat's card doors, as its client knows them. Sent
    /// to an external source beside the observation (the observation stays
    /// small). Worker only (it allocates).
    pub fn places_json(&self) -> Value {
        json!({
            "the_gate": self.gate.map(|p| p.json()),
            "works": self.works[..usize::from(self.works_len)].iter().map(WorkSense::json).collect::<Vec<_>>(),
            "vaults": if self.gate_open {
                "open: the landmarks' steel doors open with E; loot takes them"
            } else {
                "sealed: the steel doors at the landmarks open when THE SEVERED GATE does"
            },
            "stones": {
                "read": self.stones_read,
                "known": self.stones_known,
                "nearest_unread": self.unread_stone.map(|p| p.json()),
                "glyphs_i_read": format!("{} of {}", self.glyphs, self.alphabet),
            },
            "locks": self.locks[..usize::from(self.locks_len)].iter().map(LockSense::json).collect::<Vec<_>>(),
            "ziggurat_doors": self.card_doors[..usize::from(self.card_doors_len)].iter().map(CardDoorSense::json).collect::<Vec<_>>(),
            "announced": self.marks.iter().flatten().map(|m| m.json(self.tick)).collect::<Vec<_>>(),
            "news": self.news.json(self.tick),
        })
    }

    /// Its friend (`--friend`), by the label a chat log shows: `null` with
    /// none named. Sent beside the observation, as `team` is. Worker only.
    pub fn friend_json(&self) -> Value {
        let f = &self.friend;
        if !f.set {
            return Value::Null;
        }
        let hex = f.who.address.to_hex();
        json!({
            "name": f.who.label(),
            "wallet": core::str::from_utf8(&hex).unwrap_or(""),
            "online": f.online,
            "on_my_team": f.on_team,
            "in_sight": f.in_sight.json(),
            "in_invite_reach": f.reachable,
            "invited_me": f.invited_me,
        })
    }

    /// Its crew and job (`agent::society`), and what the job asks of it now
    /// (`duty`, a goal off the options, and why): `null` outside a society.
    /// Sent beside the observation, as `team` is. Worker only.
    pub fn crew_json(&self) -> Value {
        let soc = &self.society;
        if !soc.set {
            return Value::Null;
        }
        let duty = crew_work(self);
        json!({
            "job": soc.role.name(),
            "crewmates": soc.crew,
            "crewmates_on_team": soc.crew_on_team,
            "intruders_at_home": soc.intruders.count,
            "duty": duty.map(|(g, _)| g.label().as_str().to_owned()),
            "why": duty.map(|(_, why)| why.trim_start_matches("society: ")),
        })
    }

    /// Who its team is and whose invite waits, by the labels a chat log
    /// shows. Sent to an external source beside the observation, as
    /// `heard` is, never inside it. Worker only (it allocates).
    pub fn team_json(&self) -> Value {
        let t = &self.team;
        json!({
            "invite_from": t.invited.then(|| t.invite_from.label()),
            "teammates": t.who[..t.who_len as usize].iter().map(Who::label).collect::<Vec<_>>(),
            "near": t.near[..t.near_len as usize].iter().map(Who::label).collect::<Vec<_>>(),
        })
    }

    /// The model-visible state. Worker only (it allocates).
    pub fn to_json(&self) -> Value {
        let meter = |v: u16, max: u16| {
            if max == 0 {
                Value::Null
            } else {
                json!([v, max])
            }
        };
        let mut v = json!({
            // No vitals yet: the body is still coming onto the island.
            "body": match self.body {
                BodyState::Alive if self.hp_max == 0 => "spawning",
                BodyState::Alive => "alive",
                BodyState::Wounded => "wounded",
                BodyState::Dead => "dead",
            },
            "health": meter(self.hp, self.hp_max),
            "food": meter(self.food, self.food_max),
            "water": meter(self.water, self.water_max),
            "condition": self.condition.json(),
            "pack": {
                "items": self.items().iter().map(|(n, c)| json!({"name": n.as_str(), "count": c})).collect::<Vec<_>>(),
                "free_slots": self.free_slots,
            },
            "craftable_now": self.craftable().iter().map(|n| n.as_str()).collect::<Vec<_>>(),
            "in_view": {
                "trees": self.trees.json(),
                "stone_nodes": self.stone_nodes.json(),
                "ore_nodes": self.ore_nodes.json(),
                "berry_bushes": self.bushes.json(),
                "hemp": self.hemp.json(),
                "players": self.players.json(),
                "humans": self.humans.json(),
                "animals": self.animals.json(),
            },
            "water_nearby": self.water_near.json(),
            "threats": self.threats().iter().map(Threat::json).collect::<Vec<_>>(),
            "last_fight": self.last_fight.map(Why::text),
            "last_goal": self.last.map(|r| json!({
                "goal": r.goal.label().as_str(),
                "outcome": r.outcome.word(),
                "why": r.outcome.why().map(Why::text),
                "gained": r.gained,
                "seconds": r.secs,
            })),
            "current_goal": self.current.map(|r| json!({
                "goal": r.goal.label().as_str(),
                "gained": r.gained,
                "seconds": r.secs,
            })),
            "recent_goals": self.recent.iter().map(|r| json!({
                "goal": r.goal.label().as_str(),
                "outcome": r.outcome.word(),
                "why": r.outcome.why().map(Why::text),
                "gained": r.gained,
                "seconds": r.secs,
                "by": r.by.word(),
            })).collect::<Vec<_>>(),
            "your_last_answer": self.answer.as_ref().map(AnswerFate::json),
            "hits_taken_since_last_decision": self.hits,
            "deaths": self.deaths,
            "respawns": self.respawns,
            "sleeping_bags_down": self.bags,
            "my_death_backpack": self.backpack.json_held(&self.lost[..usize::from(self.lost_len)], self.lost_ago_s),
            "home": self.home.json(),
            "a_sleeping_bag_is_ready": self.bag_ready,
            "night": self.night,
            "base_next": {
                "milestone": self.milestone.word(),
                "missing": self.needs().iter().zip(&self.needs_parts).map(|((n, c), (costs, carry, boxed))| json!({"name": n.as_str(), "count": c, "costs": costs, "you_carry": carry, "boxed": boxed})).collect::<Vec<_>>(),
                "raw": self.raw().iter().map(|(n, c)| json!({"name": n.as_str(), "count": c})).collect::<Vec<_>>(),
                "waiting_on_work": self.held_by.map(|n| n.as_str().to_owned()),
            },
            "stations": { "workbench": self.bench, "furnace": self.furnace },
            "repair_would_mend": (self.repair_item != Name::EMPTY).then(|| self.repair_item.as_str()),
            "loot_known": self.loot.json(),
            "loot_place": self.loot_place.map(|p| p.json()),
            "raid_targets": self.raid.json(),
            "raid_owner": self.raid_owner.word(),
            "my_box": {
                "holds": self.stored().iter().map(|(n, c)| json!({"name": n.as_str(), "count": c})).collect::<Vec<_>>(),
                "has_what_the_base_needs": self.take_out,
            },
            "cupboard_needs_feeding": self.feed,
            "team": self.team.json(),
            "team_home_holds": self.home_holds().iter().map(|(n, c)| json!({"name": n.as_str(), "count": c})).collect::<Vec<_>>(),
            "asked_because": self.trigger.word(),
            "failed_lately": self.held_goals().map(|g| g.label().as_str().to_owned()).collect::<Vec<_>>(),
        });
        // A society's body is told its place in it; a lone one is sent
        // nothing for it.
        if self.society.set {
            v["society"] = self.society.json();
        }
        if self.hosting {
            v["hosting"] = json!(true);
        }
        if let Some((_, off)) = self.abroad.heli {
            v["helicopter_hunting_near_m"] = json!(off);
        }
        v
    }
}

/// What a bare body makes itself to wear, the warmest for its cloth first:
/// thirty of it keeps near half the cold off, and two pieces are not what
/// the attack helicopter hunts a body for.
pub const CLOTHES: [&str; 2] = ["Burlap Tunic", "Burlap Gloves"];
/// ...and the cloth they take.
pub const CLOTHES_CLOTH: u32 = 30;
/// This much of the cold's meter is worth a stop to dress.
const CHILLED_PCT: u8 = 25;

/// Something of [`CLOTHES`] it is without and can make now.
fn to_wear(s: &Summary) -> Option<Name> {
    CLOTHES.iter().find_map(|c| s.makes(c))
}

/// Living in a base whose boxes are all full: put another box down, or
/// make one to put down (#551, #552).
fn more_room(s: &Summary) -> Option<(Goal, &'static str)> {
    // A crew's boxes are its founder's to put down, where they are out of
    // the way: one of a crewmate's stood on the walk to the cupboard, and the
    // founder never got out of its own base again.
    if !(s.team.home_full && s.team.lives_there) || s.society.set {
        return None;
    }
    if s.offers(Goal::AddBox) {
        return Some((
            Goal::AddBox,
            "scripted: the team's boxes are full; another one",
        ));
    }
    // One in the pack that cannot go down yet (the floor refused it a
    // moment ago) is not a reason to make a second.
    let item = crate::agent::build::BOX_ITEM;
    let craft = Goal::Craft(Name::new(item.as_bytes())?);
    (s.count_of(item) == 0 && s.offers(craft))
        .then_some((craft, "scripted: the team's boxes are full; a box for them"))
}

/// A decision's one-line reason: printable ASCII, whitespace collapsed,
/// truncated. Never a prompt, a key or a raw response body.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Reason {
    bytes: [u8; REASON_BYTES],
    len: u8,
}

impl Reason {
    pub const EMPTY: Self = Self {
        bytes: [0; REASON_BYTES],
        len: 0,
    };

    pub fn from_text(text: &str) -> Self {
        let mut out = Self::EMPTY;
        let mut space = false;
        for &b in text.as_bytes() {
            if out.len as usize == REASON_BYTES {
                break;
            }
            let b = if b.is_ascii_whitespace() { b' ' } else { b };
            if !(0x20..=0x7e).contains(&b) {
                continue;
            }
            if b == b' ' && (space || out.len == 0) {
                continue;
            }
            space = b == b' ';
            out.bytes[out.len as usize] = b;
            out.len += 1;
        }
        while out.len > 0 && out.bytes[out.len as usize - 1] == b' ' {
            out.len -= 1;
        }
        out
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }
}

impl std::fmt::Debug for Reason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

/// One accepted answer.
#[derive(Clone, Copy, Debug)]
pub struct Choice {
    pub goal: Goal,
    pub confidence: f64,
    pub reason: Reason,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// A line to say out loud: an external source's own, or the scripted
    /// policy's fixed answer to an order.
    pub say: Say,
    /// The team's lock code, as a teammate gave it (an external agent's
    /// `"code"`, or a number on team chat for the scripted policy): kept
    /// for the locks on the way to the team's chest.
    pub code: Option<crate::agent::lock::LockCode>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SourceKind {
    Scripted,
    External,
    /// A classifier distilled from recorded decisions (`distill.rs`).
    Student,
}

impl SourceKind {
    pub fn label(self) -> &'static str {
        match self {
            SourceKind::Scripted => "Scripted",
            SourceKind::External => "External agent",
            SourceKind::Student => "Student",
        }
    }
}

/// Blocking by design: invoked on the decision worker (or inline for a
/// non-blocking, allocation-free source). Sources bound their own I/O; the
/// mind rejects late replies but cannot cancel a source.
pub trait DecisionSource: Send + 'static {
    fn kind(&self) -> SourceKind;
    fn decide(&mut self, summary: &Summary) -> Result<Choice, String>;
    /// [`Self::decide`], told while it waits of a newer look at the same
    /// decision: `fresher()` hands one when the body's team changed since
    /// it asked (`Mind::refresh`). A source that shows its asker the
    /// decision (an external agent, an MCP harness) shows the newer one
    /// under the same id and deadline and judges the answer by its
    /// options; the rest ignore it.
    fn decide_fresh(
        &mut self,
        summary: &Summary,
        fresher: &mut dyn FnMut() -> Option<Summary>,
    ) -> Result<Choice, String> {
        let _ = fresher;
        self.decide(summary)
    }
    /// A bug report the last answer carried (`bugs.rs`), for the body to
    /// file. Only an external or MCP mind writes them.
    fn take_note(&mut self) -> Option<crate::bugs::Note> {
        None
    }
    /// A plan the last answer left for the turns it does not answer (`act`'s
    /// `plan`). Only an external or MCP mind writes them.
    fn take_plan(&mut self) -> Option<Plan> {
        None
    }
    /// What the body is beyond this look, for the next request: its
    /// `character`, its `memory`, the `strategy` it left (`memory.rs`), as
    /// keys beside the observation. Only a source that shows its asker the
    /// turn (an external agent, an MCP harness) uses it; wrappers pass it on.
    fn set_context(&mut self, ctx: &serde_json::Map<String, Value>) {
        let _ = ctx;
    }
    /// What the last answer said beyond its goal: a thought, a strategy,
    /// stances (`memory::Extras`). Only an external or MCP mind writes them.
    fn take_extras(&mut self) -> Option<crate::memory::Extras> {
        None
    }
    /// Plan steps the scripted policy has seen through so far
    /// (`Plan::next`), for the bench.
    fn plan_done(&self) -> u32 {
        0
    }
    /// Whether someone its memory holds as an enemy is in view now
    /// (`memory::Memory::feared`), set before each ask by
    /// `memory::Remembering`. The scripted policy runs from them sooner;
    /// wrappers pass it on.
    fn set_feared(&mut self, feared: bool) {
        let _ = feared;
    }
}

/// Steps a mind may leave its autopilot.
pub const PLAN_STEPS: usize = 8;

/// One step of a plan: a goal, done for good once the pack holds `until`.
/// A step with no `until` is never done.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlanStep {
    pub goal: Goal,
    pub until: Option<(Name, u32)>,
}

/// What a mind leaves the scripted autopilot for the turns it misses
/// (`Scripted::plan`): "gather wood until I hold 1515, then build". An
/// agent that thinks in sessions asked for it (2026-10-18), so the turns
/// between follow its strategy rather than the playbook's.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Plan {
    pub steps: [Option<PlanStep>; PLAN_STEPS],
}

impl Plan {
    /// A reply's `plan`: missing or null leaves it be (`None`); `[]` clears
    /// it; at most [`PLAN_STEPS`] steps `{"goal": label, "until": {"item":
    /// name, "count": n}}` replace it. A bad one is refused whole.
    pub fn parse(v: &Value) -> Result<Option<Plan>, String> {
        let steps = match v {
            Value::Null => return Ok(None),
            Value::Array(steps) => steps,
            _ => return Err("plan is a list of steps".into()),
        };
        if steps.len() > PLAN_STEPS {
            return Err(format!("a plan has at most {PLAN_STEPS} steps"));
        }
        let mut plan = Plan::default();
        for (i, step) in steps.iter().enumerate() {
            let label = step["goal"].as_str().ok_or("each plan step needs a goal")?;
            let goal =
                Goal::named(label).ok_or_else(|| format!("plan step {label:?} is not a goal"))?;
            if matches!(goal, Goal::Give(_) | Goal::GiveMate(..) | Goal::GiveBag(_)) {
                return Err(format!(
                    "plan step {label:?}: a give is a live answer, never a plan step"
                ));
            }
            let until = match &step["until"] {
                Value::Null => None,
                u => {
                    let item = u["item"].as_str().and_then(|n| Name::new(n.as_bytes()));
                    let count = u["count"]
                        .as_u64()
                        .filter(|&c| (1..=u64::from(u32::MAX)).contains(&c));
                    match (item, count) {
                        (Some(item), Some(count)) => Some((item, count as u32)),
                        _ => {
                            return Err(
                                "a step's until is {\"item\": a name, \"count\": a number}".into()
                            )
                        }
                    }
                }
            };
            plan.steps[i] = Some(PlanStep { goal, until });
        }
        Ok(Some(plan))
    }

    pub fn len(&self) -> usize {
        self.steps.iter().flatten().count()
    }

    /// The steps done, in order: those before the first whose `until` the
    /// pack does not hold yet (a step with none is never done).
    pub fn done(&self, s: &Summary) -> u8 {
        self.steps
            .iter()
            .flatten()
            .take_while(|st| {
                st.until
                    .is_some_and(|(item, n)| s.count_of(item.as_str()) >= n)
            })
            .count() as u8
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The first step not yet done, if it is on offer now. One that is not
    /// leaves the turn to the playbook rather than skipping ahead: "until
    /// 1515 wood, then build" builds only once the wood is in.
    pub fn next(&self, s: &Summary) -> Option<Goal> {
        let step = self.steps.iter().flatten().find(|st| {
            st.until
                .is_none_or(|(item, n)| s.count_of(item.as_str()) < n)
        })?;
        s.offers(step.goal).then_some(step.goal)
    }
}

/// Fixed request windows. A window opens at its first request and closes
/// `span` later; the next request opens a new one.
#[derive(Clone, Copy, Debug)]
struct Window {
    start: Option<Instant>,
    count: u32,
    span: Duration,
}

impl Window {
    fn roll(&mut self, now: Instant) {
        if self
            .start
            .is_some_and(|start| now.saturating_duration_since(start) >= self.span)
        {
            self.start = None;
            self.count = 0;
        }
    }

    fn record(&mut self, now: Instant) {
        self.roll(now);
        self.start.get_or_insert(now);
        self.count = self.count.saturating_add(1);
    }
}

/// The request ceiling. Counts requests sent, answered or not: a provider
/// may bill a request whose answer could not be used.
#[derive(Clone, Copy, Debug)]
pub struct SpendGuard {
    per_hour: u32,
    per_day: u32,
    hour: Window,
    day: Window,
}

impl SpendGuard {
    pub fn new(per_hour: u32, per_day: u32) -> Self {
        Self {
            per_hour,
            per_day,
            hour: Window {
                start: None,
                count: 0,
                span: Duration::from_secs(3600),
            },
            day: Window {
                start: None,
                count: 0,
                span: Duration::from_secs(86400),
            },
        }
    }

    pub fn allow(&mut self, now: Instant) -> bool {
        self.hour.roll(now);
        self.day.roll(now);
        self.hour.count < self.per_hour && self.day.count < self.per_day
    }

    pub fn record(&mut self, now: Instant) {
        self.hour.record(now);
        self.day.record(now);
    }

    /// Requests in the current hour and day windows, and the two ceilings.
    pub fn counts(&self) -> (u32, u32, u32, u32) {
        (self.hour.count, self.per_hour, self.day.count, self.per_day)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MindConfig {
    /// The floor between two requests: the operator's once-per-second
    /// ceiling ([`THINK_INTERVAL`]), also the backoff unit.
    pub interval: Duration,
    /// How long an answer stays usable, and how stale a snapshot may be.
    pub timeout: Duration,
    pub heartbeat: Duration,
    pub per_hour: u32,
    pub per_day: u32,
}

impl Default for MindConfig {
    fn default() -> Self {
        Self {
            interval: THINK_INTERVAL,
            timeout: REQUEST_TIMEOUT,
            heartbeat: Duration::from_secs(HEARTBEAT_SECS),
            per_hour: MAX_REQUESTS_HOUR,
            per_day: MAX_REQUESTS_DAY,
        }
    }
}

impl MindConfig {
    pub fn check(&self) -> Result<(), String> {
        let limit = Duration::from_secs(60);
        // A harness's think (MCP `--autopilot-s`) may run past the minute.
        let timeout_limit = Duration::from_secs(180);
        if self.interval < THINK_INTERVAL
            || self.interval > limit
            || self.timeout.is_zero()
            || self.timeout > timeout_limit
        {
            return Err(
                "decision interval must be 1..60 s (never under the once-per-second ceiling) and the timeout (0, 180 s]".into(),
            );
        }
        if self.heartbeat < self.interval || self.heartbeat > Duration::from_secs(3600) {
            return Err("heartbeat must be between the decision interval and one hour".into());
        }
        if self.per_hour == 0 || self.per_day == 0 {
            return Err("request ceilings must be at least one".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MindStats {
    pub requests: u64,
    pub decisions: u64,
    pub failures: u64,
    /// Answers that arrived after their deadline and were refused.
    pub late: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Times the spend guard paused decisions.
    pub pauses: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Ready,
    Asking,
    BackingOff,
    Paused,
}

impl Mode {
    pub fn text(self) -> &'static str {
        match self {
            Mode::Ready => "ready",
            Mode::Asking => "deciding",
            Mode::BackingOff => "backing off after a failed decision",
            Mode::Paused => "paused: spend cap",
        }
    }
}

type Ask = (u32, Summary);
type Reply = (u32, Option<Choice>);
/// A newer look at request `.0` (`Mind::refresh`).
type Fresh = (u32, Summary);

/// One request outstanding, a bounded answer, strict acceptance, explicit
/// failure, and no substitute decisions: a failed or refused request leaves
/// the body without a goal until a real answer arrives.
pub struct Mind {
    kind: SourceKind,
    inline: Option<Box<dyn DecisionSource>>,
    inline_reply: Option<Reply>,
    asks: Option<rtrb::Producer<Ask>>,
    replies: Option<rtrb::Consumer<Reply>>,
    /// Bug reports from the worker's source, for the body to file.
    notes: Option<rtrb::Consumer<crate::bugs::Note>>,
    /// Newer looks at the request out, for a source that shows its asker
    /// the decision (an external agent or MCP harness).
    fresh: Option<rtrb::Producer<Fresh>>,
    worker: Option<std::thread::JoinHandle<()>>,
    cfg: MindConfig,
    next_allowed: Instant,
    pending: Option<(u32, Instant)>,
    next_id: u32,
    failures: u32,
    guard: SpendGuard,
    paused: bool,
    /// Requests its source answers without a model call (the autopilot's
    /// own turns, `autopilot.rs`): never held by the spend guard.
    free_when: Option<fn(&Summary) -> bool>,
    pub stats: MindStats,
    /// The last accepted answer, for display.
    pub last: Option<Choice>,
    /// The goal of the last answer refused as late, until the body takes
    /// it ([`Mind::take_late`]) to tell the mind.
    last_late: Option<Goal>,
}

impl Mind {
    /// Its next decision may go at `now` (`Survivor::set_clock`).
    pub fn set_clock(&mut self, now: Instant) {
        self.next_allowed = now;
    }

    /// Decisions on a dedicated worker thread: the shape for any source
    /// that blocks or allocates (an external agent's pipes, an MCP harness).
    pub fn new(source: impl DecisionSource, cfg: MindConfig) -> Result<Self, String> {
        cfg.check()?;
        let kind = source.kind();
        let (asks, mut inbox) = rtrb::RingBuffer::<Ask>::new(1);
        let (mut outbox, replies) = rtrb::RingBuffer::<Reply>::new(1);
        // Full: the body has not filed the last one yet; this one is dropped.
        let (mut notes_out, notes) = rtrb::RingBuffer::<crate::bugs::Note>::new(2);
        // Only a source that shows its asker the decision takes a newer
        // look at it; for the rest the body never builds one.
        let (fresh, mut fresh_in) = rtrb::RingBuffer::<Fresh>::new(1);
        let fresh = (kind == SourceKind::External).then_some(fresh);
        let mut source = source;
        let worker = std::thread::Builder::new()
            .name("agent-decisions".into())
            .spawn(move || loop {
                let (id, summary) = match inbox.pop() {
                    Ok(ask) => ask,
                    Err(_) if inbox.is_abandoned() => break,
                    Err(_) => {
                        std::thread::park();
                        continue;
                    }
                };
                let start = Instant::now();
                // A newer look at this request; one at an older is dropped.
                let mut fresher = || {
                    while let Ok((of, newer)) = fresh_in.pop() {
                        if of == id {
                            return Some(newer);
                        }
                    }
                    None
                };
                let answer = source.decide_fresh(&summary, &mut fresher);
                // How the goal before ended, when that is why it was asked:
                // a goal that keeps ending at once is otherwise a line that
                // only repeats.
                let after = match (summary.trigger, summary.last) {
                    (Trigger::Completed | Trigger::Failed | Trigger::Interrupted, Some(r)) => {
                        format!(
                            " [after {} {}{}, {} s]",
                            r.goal.label().as_str(),
                            r.outcome.word(),
                            r.outcome
                                .why()
                                .map(|w| format!(": {}", w.text()))
                                .unwrap_or_default(),
                            r.secs
                        )
                    }
                    _ => String::new(),
                };
                match &answer {
                    Ok(c) => eprintln!(
                        "mind[{}]: {} ({:.3}), {} ms, {} input tokens; {}{after}",
                        source.kind().label(),
                        c.goal.label().as_str(),
                        c.confidence,
                        start.elapsed().as_millis(),
                        c.input_tokens,
                        c.reason.as_str()
                    ),
                    Err(e) => eprintln!(
                        "mind[{}]: {e}; no goal until the next answer",
                        source.kind().label()
                    ),
                }
                if let Some(note) = source.take_note() {
                    let _ = notes_out.push(note);
                }
                // Error text is dropped here, never on the input loop.
                if outbox.push((id, answer.ok())).is_err() {
                    break;
                }
            })
            .map_err(|e| format!("decision worker: {e}"))?;
        let mut mind = Self::with(kind, None, Some(asks), Some(replies), Some(worker), cfg);
        mind.notes = Some(notes);
        mind.fresh = fresh;
        Ok(mind)
    }

    /// Decisions on the caller's thread. Only for a source whose `decide`
    /// never blocks and never allocates (the scripted policy); the lockstep
    /// tests use it so a run is a function of its inputs alone.
    pub fn inline(source: impl DecisionSource, cfg: MindConfig) -> Result<Self, String> {
        cfg.check()?;
        let kind = source.kind();
        Ok(Self::with(
            kind,
            Some(Box::new(source)),
            None,
            None,
            None,
            cfg,
        ))
    }

    fn with(
        kind: SourceKind,
        inline: Option<Box<dyn DecisionSource>>,
        asks: Option<rtrb::Producer<Ask>>,
        replies: Option<rtrb::Consumer<Reply>>,
        worker: Option<std::thread::JoinHandle<()>>,
        cfg: MindConfig,
    ) -> Self {
        let now = Instant::now();
        Self {
            kind,
            inline,
            inline_reply: None,
            asks,
            replies,
            notes: None,
            fresh: None,
            worker,
            cfg,
            next_allowed: now,
            pending: None,
            next_id: 1,
            failures: 0,
            guard: SpendGuard::new(cfg.per_hour, cfg.per_day),
            paused: false,
            free_when: None,
            stats: MindStats::default(),
            last: None,
            last_late: None,
        }
    }

    /// Requests `rule` says cost nothing are never held by, or counted
    /// against, the spend guard: a buddy whose friend is away plays all day
    /// on the scripted policy without spending the day's ceiling.
    pub fn free_when(mut self, rule: fn(&Summary) -> bool) -> Self {
        self.free_when = Some(rule);
        self
    }

    pub fn kind(&self) -> SourceKind {
        self.kind
    }

    pub fn config(&self) -> MindConfig {
        self.cfg
    }

    pub fn guard(&self) -> &SpendGuard {
        &self.guard
    }

    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn mode(&self, now: Instant) -> Mode {
        if self.pending.is_some() {
            Mode::Asking
        } else if self.paused {
            Mode::Paused
        } else if self.failures > 0 && now < self.next_allowed {
            Mode::BackingOff
        } else {
            Mode::Ready
        }
    }

    /// A bug report its source's answers carried, late answers' included:
    /// a report does not go stale with the goal it came with.
    pub fn take_note(&mut self) -> Option<crate::bugs::Note> {
        match &mut self.inline {
            Some(source) => source.take_note(),
            None => self.notes.as_mut()?.pop().ok(),
        }
    }

    /// Accept at most one answer. A reply to an expired or superseded
    /// request is a failure, never a goal.
    pub fn poll(&mut self, now: Instant) -> Option<Choice> {
        let (id, answer) = match self.inline_reply.take() {
            Some(reply) => reply,
            None => self.replies.as_mut()?.pop().ok()?,
        };
        let Some((pending, sent)) = self.pending else {
            self.stats.late += 1;
            self.refused_late(answer);
            return None;
        };
        if pending != id {
            self.stats.late += 1;
            self.refused_late(answer);
            return None;
        }
        self.pending = None;
        let fresh = now.saturating_duration_since(sent) < self.cfg.timeout;
        match answer {
            Some(choice) if fresh => {
                self.stats.decisions += 1;
                self.stats.input_tokens += choice.input_tokens;
                self.stats.output_tokens += choice.output_tokens;
                self.failures = 0;
                self.last = Some(choice);
                Some(choice)
            }
            other => {
                if other.is_some() {
                    self.stats.late += 1;
                    self.refused_late(other);
                }
                self.stats.failures += 1;
                self.failures = (self.failures + 1).min(6);
                self.next_allowed = now + self.cfg.interval * (1 << self.failures);
                None
            }
        }
    }

    /// The goal of an answer [`Mind::poll`] refused as late since this was
    /// last asked: never played, and the mind is told so.
    pub fn take_late(&mut self) -> Option<Goal> {
        self.last_late.take()
    }

    /// A late answer is kept for the mind to be told of, unless it was a
    /// turn the autopilot played without asking it (`autopilot::unasked`):
    /// that one was never the mind's, and its own last answer's fate stands.
    fn refused_late(&mut self, answer: Option<Choice>) {
        if let Some(c) = answer.filter(|c| !crate::autopilot::unasked(c.reason.as_str())) {
            self.last_late = Some(c.goal);
        }
    }

    /// Send one request if the floor, the backoff, the spend guard and the
    /// single outstanding slot all allow it. True when a request went out.
    /// The scripted policy and a student cost nothing to ask, so the spend
    /// guard never holds them: a house bot asking every few seconds would
    /// otherwise reach the day's ceiling hours before its run ends and stand
    /// still.
    pub fn ask(&mut self, now: Instant, summary: &Summary) -> bool {
        if self.pending.is_some() || now < self.next_allowed {
            return false;
        }
        let free = matches!(self.kind, SourceKind::Scripted | SourceKind::Student)
            || self.free_when.is_some_and(|f| f(summary));
        if !free && !self.guard.allow(now) {
            if !self.paused {
                self.paused = true;
                self.stats.pauses += 1;
            }
            return false;
        }
        self.paused = false;
        let id = self.next_id;
        if let Some(source) = self.inline.as_mut() {
            let answer = source.decide(summary);
            self.inline_reply = Some((id, answer.ok()));
        } else {
            let Some(tx) = self.asks.as_mut() else {
                return false;
            };
            if tx.push((id, *summary)).is_err() {
                return false;
            }
            if let Some(worker) = &self.worker {
                worker.thread().unpark();
            }
        }
        self.next_id = self.next_id.wrapping_add(1);
        self.pending = Some((id, now));
        if !free {
            self.guard.record(now);
        }
        self.stats.requests += 1;
        self.next_allowed = now + self.cfg.interval;
        true
    }

    /// Whether a newer look at the request out would reach its source: one
    /// is out, and the source shows its asker the decision.
    pub fn refreshes(&self) -> bool {
        self.pending.is_some() && self.fresh.is_some()
    }

    /// Hand the source a newer look at the request out, for the asker to
    /// read under the same id and deadline (`DecisionSource::decide_fresh`).
    /// Not a request: no floor, guard or count. True when it went.
    pub fn refresh(&mut self, summary: &Summary) -> bool {
        let (Some((id, _)), Some(tx)) = (self.pending, self.fresh.as_mut()) else {
            return false;
        };
        tx.push((id, *summary)).is_ok()
    }

    /// Forget an outstanding request whose answer can no longer be used
    /// (it has aged past the deadline). The worker's reply, if it comes,
    /// is refused as late. Counts as a failure.
    pub fn expire(&mut self, now: Instant) {
        if let Some((_, sent)) = self.pending {
            if now.saturating_duration_since(sent) >= self.cfg.timeout + self.cfg.interval {
                self.pending = None;
                self.stats.failures += 1;
                self.failures = (self.failures + 1).min(6);
                self.next_allowed = now + self.cfg.interval * (1 << self.failures);
            }
        }
    }
}

impl Drop for Mind {
    fn drop(&mut self) {
        // Close the inbox before joining; sources bound their own I/O.
        self.asks.take();
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

/// Explicit offline goals, never a fallback for a failed model request.
/// Deterministic from the summary and what its team told it;
/// allocation-free.
#[derive(Default)]
pub struct Scripted {
    rotation: u8,
    /// A teammate's standing order (`agent::orders`): follow them, or hold
    /// here, until another order or until it has no team.
    standing: Option<Order>,
    /// A run or the walk home a teammate asked for, not yet started.
    errand: Option<Order>,
    /// A person near it asked to team up, in local chat.
    asked: bool,
    /// The answer to say with the next choice, and a code a teammate gave.
    say: Say,
    code: Option<crate::agent::lock::LockCode>,
    /// What its mind left it for the turns it plays alone (`Plan`).
    plan: Plan,
    /// Its character's numbers (`character::Knobs`): the playbook's own
    /// constants unless a character says otherwise.
    knobs: Knobs,
    /// The plan's steps seen done so far, and every step done all run
    /// (`DecisionSource::plan_done`).
    plan_seen: u8,
    plan_done: u32,
    /// The body whose team-chat lines it takes as orders though it is an
    /// agent: the mind leading its crew (`--minds N`). Other agents' lines
    /// are never orders, so two scripted bodies cannot order each other.
    leader: Option<protocol::Address>,
    /// The one whose team-chat lines it obeys, person or agent
    /// (`--commander`): with one set, nobody else's lines are orders.
    commander: Option<protocol::Address>,
    /// Someone its memory holds as an enemy is in view
    /// (`DecisionSource::set_feared`).
    feared: bool,
    /// A host off finding food and water before it waits at THE GATE
    /// ([`SCRIPTED_HOST_FED_PCT`]).
    stocking: bool,
}

/// What a society member's crew asks of it now, as the scripted policy
/// picks it: coming together at THE GATE, then its job (`Role`).
pub fn crew_work(s: &Summary) -> Option<(Goal, &'static str)> {
    founding(s).or_else(|| society_work(s))
}

/// Its crew is still coming together at THE GATE: the turns a mind other
/// than the scripted policy never takes (`autopilot::ALONE`), since a crew
/// that does not meet is no crew.
pub fn crew_forming(s: &Summary) -> bool {
    founding(s).is_some()
}

/// A society's crew coming together (`agent::society`): the founder
/// invites a crewmate in reach, else waits at THE GATE while some of the
/// crew is not on its team; a crewmate off its founder's team goes there
/// to be invited. Saying yes is `join_team`, which is only offered for a
/// crewmate's invite. Starving with none of the crew in sight, a body looks
/// for food first: crews stood at their founder's wall until the hunger
/// killed them.
fn founding(s: &Summary) -> Option<(Goal, &'static str)> {
    let soc = &s.society;
    if !soc.set {
        return None;
    }
    let founder = soc.role == Role::Founder;
    if founder && soc.crew_reachable && s.offers(Goal::Invite) {
        return Some((Goal::Invite, "society: a crewmate is here, inviting them"));
    }
    let apart = if founder {
        soc.crew_missing > 0
    } else {
        !soc.founded
    };
    if !apart || !s.offers(Goal::Meet) {
        return None;
    }
    let least = pct(s.food, s.food_max).min(pct(s.water, s.water_max));
    if least < STARVING_PCT && soc.crew_near.count == 0 {
        if let Some(food) = forage(s) {
            return Some(food);
        }
    }
    let why = if founder {
        "society: waiting for the crew at THE GATE"
    } else {
        "society: to my founder at THE GATE"
    };
    Some((Goal::Meet, why))
}

/// Lies about everywhere: gathered, not bought.
fn gatherable(name: &str) -> bool {
    matches!(name, "Wood" | "Stone" | "Metal Ore" | "Sulfur Ore")
}

/// Something the next step of the base is short of that this body can see to
/// now: made of what it carries, bought with its junk, or gathered in view.
/// A crewmate's needs are its crew's (`agent::society::Asks`).
fn errand(s: &Summary) -> Option<(Goal, &'static str)> {
    let asked = || s.needs().iter().chain(s.raw()).map(|r| r.0);
    if let Some(name) = asked().find(|n| s.offers(Goal::Craft(*n))) {
        return Some((Goal::Craft(name), "society: making what the base needs"));
    }
    let fed = pct(s.food, s.food_max).min(pct(s.water, s.water_max)) >= ERRAND_METER_PCT;
    if let Some(name) = asked()
        .filter(|n| fed && !gatherable(n.as_str()))
        .find(|n| s.offers(Goal::Buy(*n)))
    {
        return Some((Goal::Buy(name), "society: buying what the base needs"));
    }
    s.raw().iter().chain(s.needs()).find_map(|(name, _)| {
        let (goal, seen) = match name.as_str() {
            "Wood" => (Goal::GatherWood, s.trees.count > 0),
            "Stone" => (Goal::GatherStone, s.stone_nodes.count > 0),
            "Cloth" => (Goal::GatherHemp, s.hemp.count > 0),
            "Metal Ore" | "Sulfur Ore" => (Goal::GatherOre, s.ore_nodes.count > 0),
            "Animal Fat" | "Leather" | "Bone Fragments" => (Goal::Hunt, s.animals.count > 0),
            _ => return None,
        };
        (seen && s.offers(goal)).then_some((goal, "society: what the base needs is in view"))
    })
}

/// Short of something THE GATE sells and of the junk for it: wood and stone
/// go to SALVAGE by the load. A thousand wood is a minute's work and pays
/// what a barrel does; an island's roads are bare of barrels by noon.
fn raise_junk(s: &Summary) -> Option<(Goal, &'static str)> {
    let short = s
        .needs()
        .iter()
        .chain(s.raw())
        .any(|(n, _)| STALL_SOLD.contains(&n.as_str()));
    if !short || s.gate.is_none() {
        return None;
    }
    let fed = pct(s.food, s.food_max).min(pct(s.water, s.water_max)) >= ERRAND_METER_PCT;
    let stuffs = [
        ("Stone", Goal::GatherStone, s.stone_nodes.count > 0),
        ("Wood", Goal::GatherWood, s.trees.count > 0),
    ];
    for (name, _, seen) in stuffs {
        let load = if seen && s.free_slots > SCRIPTED_STASH_FREE_SLOTS {
            SELL_LOAD
        } else {
            SELL_LEAST
        };
        let sell = Goal::Sell(Name::new(name.as_bytes())?);
        if fed && s.count_of(name) >= load && s.offers(sell) {
            return Some((sell, "scripted: selling a load for the junk the base needs"));
        }
    }
    stuffs
        .into_iter()
        .find(|&(name, goal, seen)| seen && s.count_of(name) < SELL_LOAD && s.offers(goal))
        .map(|(_, goal, _)| (goal, "scripted: a load to sell for the junk the base needs"))
}

/// What a stall has to eat, which it can pay for and carries none of.
fn stall_food(s: &Summary) -> Option<Goal> {
    let named = crate::explorer::STALL_FOOD.map(|n| (n, Name::new(n.as_bytes())));
    if named.iter().any(|(n, _)| s.count_of(n) > 0) {
        return None;
    }
    named
        .into_iter()
        .filter_map(|(_, n)| n.map(Goal::Buy))
        .find(|g| s.offers(*g))
}

/// Hungry, wherever it is: a crewmate's share of the boxes, the rations
/// stall while it has the junk, else what a starving body does ([`forage`]).
fn find_food(s: &Summary) -> Option<(Goal, &'static str)> {
    if s.team.home_has_needs && s.offers(Goal::Deliver) {
        return Some((Goal::Deliver, "scripted: hungry, home to the boxes"));
    }
    let near = s
        .gate
        .is_some_and(|g| matches!(g.distance, Distance::Here | Distance::Near | Distance::Mid));
    // The bushes round a village of seven are bare by noon: a look that
    // found none is followed by a walk to the stall, with a load to sell on
    // the way if it has no junk.
    let bare = s
        .last
        .is_some_and(|r| r.goal == Goal::Forage && r.outcome == Outcome::Failed(Why::NotFound));
    // With no room for a berry the load a crewmate carries goes for a meal,
    // however far the stall: a guard starved on its feet under four thousand
    // stone. A founder's, or a loner's, is its walls.
    let crewmate = s.society.set && s.society.role != Role::Founder;
    let stuffed = crewmate && !s.allows(Goal::Forage);
    if (near || bare || stuffed) && s.animals.count == 0 {
        if let Some(buy) = stall_food(s) {
            return Some((buy, "scripted: hungry, something to eat at the gate"));
        }
        for name in ["Wood", "Stone"] {
            let sell = Name::new(name.as_bytes()).map(Goal::Sell);
            if let Some(goal) = sell.filter(|g| s.count_of(name) >= SELL_LEAST && s.offers(*g)) {
                return Some((goal, "scripted: hungry, a load to sell for a meal"));
            }
        }
    }
    // A look farther afield only after one for a bush here.
    forage(s)
        .filter(|&(g, _)| g != Goal::Explore || s.offers(Goal::Forage))
        .map(|(g, _)| (g, "scripted: hungry, food before the rest"))
}

/// Starving, nothing edible in the pack and no bush in view (the playbook
/// asks those first): an animal it can see, else a search for bushes, and
/// one that found none goes farther afield.
fn forage(s: &Summary) -> Option<(Goal, &'static str)> {
    let bare = s
        .last
        .is_some_and(|r| r.goal == Goal::Forage && r.outcome == Outcome::Failed(Why::NotFound));
    [
        (Goal::Hunt, s.animals.count > 0),
        (Goal::Forage, !bare),
        (Goal::Explore, true),
    ]
    .into_iter()
    .find(|&(g, go)| go && s.offers(g))
    .map(|(g, _)| (g, "society: starving, food before the crew"))
}

/// A crewmate's job (`agent::society::Role`) once it lives in the crew's
/// base. The founder's is the playbook itself — the base, its stations,
/// the cooking and recycling — so it gets nothing here.
fn society_work(s: &Summary) -> Option<(Goal, &'static str)> {
    let soc = &s.society;
    if !soc.set {
        return None;
    }
    let shop_item = crate::agent::shop::SHOP_ITEM;
    let make_shop = || {
        (!soc.shop && s.count_of(shop_item) == 0)
            .then(|| s.makes(shop_item))
            .flatten()
            .map(|name| (Goal::Craft(name), "society: a vending machine for the crew"))
    };
    // The founder's job is the playbook itself — the base, its stations,
    // the cooking and recycling — and, the base done, the crew's shop: put
    // down outside it, stocked with what the base can spare, its junk taken.
    if soc.role == Role::Founder {
        if !s.milestone.settled() {
            return None;
        }
        if s.offers(Goal::KeepShop) {
            return Some((Goal::KeepShop, "society: keeping the crew's shop"));
        }
        return make_shop();
    }
    // What it carries for the base goes to its founder's hands, base or no
    // base yet; a runner's too once the crew's shop stands, for the founder
    // to sell (before then a runner sells at THE GATE).
    if (soc.role != Role::Runner || soc.shop) && s.offers(Goal::HandOver) {
        return Some((Goal::HandOver, "society: my founder can use what I carry"));
    }
    if s.team.home.count == 0 {
        return None;
    }
    if soc.brings && s.offers(Goal::Deliver) {
        return Some((
            Goal::Deliver,
            "society: home with what the base is short of",
        ));
    }
    if s.offers(Goal::Deliver) && (s.free_slots <= SCRIPTED_DELIVER_FREE || s.team.home_has_needs) {
        return Some((
            Goal::Deliver,
            "society: home to put things away and stock up",
        ));
    }
    let named = |n: &str| Name::new(n.as_bytes());
    let held = |name: &str| -> u32 {
        s.home_holds()
            .iter()
            .filter(|(n, _)| n.as_str() == name)
            .map(|(_, c)| *c)
            .sum()
    };
    match soc.role {
        Role::Guard => {
            // What it walked in with goes in the boxes, not round the ring
            // with it for the rest of the day.
            let raw: u32 = crate::agent::society::HAND_ITEMS
                .iter()
                .map(|n| s.count_of(n))
                .sum();
            if raw >= GUARD_STOW_AT && !s.team.home_full && s.offers(Goal::Deliver) {
                return Some((Goal::Deliver, "society: my pack into the crew's boxes"));
            }
            if soc.intruders.count > 0 && s.offers(Goal::Patrol) {
                return Some((Goal::Patrol, "society: an intruder at home"));
            }
            if s.offers(Goal::Raid) {
                return Some((Goal::Raid, "society: they struck our walls"));
            }
            // A lap, then a turn at what the base is short of, while it is
            // short of anything: guards walked the ring nine hours in ten
            // round a base that stood still.
            let walked = s.last.is_some_and(|r| r.goal == Goal::Patrol);
            if walked {
                if let Some(pick) = errand(s).or_else(|| raise_junk(s)) {
                    return Some(pick);
                }
            }
            if s.offers(Goal::Patrol) {
                return Some((Goal::Patrol, "society: walking the ring round home"));
            }
            // Nothing to fight with: a spear first, then the bow.
            for (item, want, needs) in crate::agent::loadout::ARM_UP {
                if s.count_of(item) >= want
                    || needs.is_some_and(|n| s.count_of(n) == 0)
                    || crate::agent::loadout::outclassed(item, |b| s.count_of(b) > 0)
                {
                    continue;
                }
                if let Some(name) = s.makes(item) {
                    return Some((Goal::Craft(name), "society: arming up to guard"));
                }
            }
            if s.trees.count > 0 && s.offers(Goal::GatherWood) {
                return Some((Goal::GatherWood, "society: wood for a spear"));
            }
            None
        }
        Role::Runner => {
            if let Some(pick) = errand(s) {
                return Some(pick);
            }
            for tool in ["Metal Hatchet", "Metal Pickaxe"] {
                if let Some(goal) = named(tool)
                    .map(Goal::Buy)
                    .filter(|g| s.offers(*g) && s.count_of(tool) == 0)
                {
                    return Some((goal, "society: a metal tool at the gate"));
                }
            }
            if s.count_of("Junk") >= RUNNER_BANK_AT && s.offers(Goal::Deliver) {
                return Some((Goal::Deliver, "society: the takings to the crew's boxes"));
            }
            // What the boxes are short of is no surplus: a load of it goes
            // home before a work is given any, or any is sold.
            let short = FARM_AIMS[..2]
                .iter()
                .any(|&(n, aim)| s.count_of(n) >= RUNNER_SELL_AT && held(n) < aim);
            if short && !s.team.home_full && s.offers(Goal::Deliver) {
                return Some((Goal::Deliver, "society: the crew's boxes are short of this"));
            }
            // The island's works before the crew's purse: what one of them
            // takes, carried there or gone for.
            if let Some(run) = work_run(s) {
                return Some(run);
            }
            // With the crew's shop standing its stuff sells there, through
            // the founder's hands (above); before then, at THE GATE.
            for name in ["Wood", "Stone"] {
                if soc.shop {
                    break;
                }
                if let Some(goal) = named(name)
                    .map(Goal::Sell)
                    .filter(|g| s.offers(*g) && s.count_of(name) >= RUNNER_SELL_AT)
                {
                    return Some((goal, "society: selling the crew's surplus at the gate"));
                }
            }
            for (goal, seen) in [
                (Goal::GatherWood, s.trees.count > 0),
                (Goal::GatherStone, s.stone_nodes.count > 0),
            ] {
                if seen && s.offers(goal) {
                    return Some((goal, "society: something to sell at the gate"));
                }
            }
            None
        }
        Role::Farmer => {
            let mut runs = [
                (Goal::SupplyWood, 0),
                (Goal::SupplyStone, 0),
                (Goal::SupplyOre, 0),
                (Goal::SupplyHemp, 0),
            ];
            for (run, (name, aim)) in runs.iter_mut().zip(FARM_AIMS) {
                run.1 = held(name).saturating_mul(100) / aim;
            }
            // First whatever the base's next step is short of; past that,
            // only what the boxes hold less of than they are for.
            let asked = |run: Goal| {
                s.raw()
                    .iter()
                    .chain(s.needs())
                    .any(|(n, _)| match n.as_str() {
                        "Wood" => run == Goal::SupplyWood,
                        "Stone" => run == Goal::SupplyStone,
                        "Metal Ore" | "Sulfur Ore" => run == Goal::SupplyOre,
                        "Cloth" => run == Goal::SupplyHemp,
                        _ => false,
                    })
            };
            if let Some(pick) =
                errand(s).filter(|(g, _)| matches!(g, Goal::Craft(_) | Goal::Buy(_)))
            {
                return Some(pick);
            }
            // A run that just found none of its kind in sight goes last: the
            // land round here is bare of it for now. Ahead of the others, a
            // run of a kind in view or remembered near: one of a kind it
            // knows of none of is a search, and searching for the shortest
            // kind every time (ore, which is rare) was all a farmer did,
            // turn about with stone, failing both (#362).
            let bare = s
                .last
                .filter(|r| matches!(r.outcome, Outcome::Failed(Why::NotFound)))
                .map(|r| r.goal);
            let known = |run: Goal| match run {
                Goal::SupplyWood => s.trees.count > 0,
                Goal::SupplyStone => s.stone_nodes.count > 0,
                Goal::SupplyOre => s.ore_nodes.count > 0,
                Goal::SupplyHemp => s.hemp.count > 0,
                _ => false,
            };
            // Of what an open work takes and a base burns through slowly, a
            // walk's worth goes there, unless the base's next step is short of
            // it. Its wood and stone are the boxes'.
            let scarce = ["Metal Fragments", "Low Grade Fuel", "Gears", "Tech Trash"];
            let short = |name: &str| {
                s.raw()
                    .iter()
                    .chain(s.needs())
                    .any(|(n, _)| n.as_str() == name)
            };
            let laden = scarce
                .iter()
                .any(|n| s.count_of(n) >= work_batch(n) && !short(n));
            if let Some(feed) = work_run(s).filter(|(g, _)| laden && *g == Goal::FeedWork) {
                return Some(feed);
            }
            runs.sort_by_key(|r| (bare == Some(r.0), !asked(r.0), !known(r.0), r.1));
            if let Some((goal, _)) = runs
                .into_iter()
                .find(|r| s.offers(r.0) && (asked(r.0) || r.1 < 100))
            {
                return Some((goal, "society: a supply run for the crew's boxes"));
            }
            // The walls' last grade is its founder's to pay for: the works
            // want hands too.
            if let Some(pick) = raise_junk(s).filter(|_| !s.milestone.settled()) {
                return Some(pick);
            }
            let plenty = |name: &str| s.count_of(name) >= SCRIPTED_PLENTY;
            if s.offers(Goal::FeedWork) && (plenty("Wood") || plenty("Stone")) {
                return Some((Goal::FeedWork, "society: plenty to give a work"));
            }
            None
        }
        Role::Founder => None,
    }
}

/// What of a quota line is worth a walk across the island.
fn work_batch(name: &str) -> u32 {
    match name {
        "Wood" | "Stone" | "Metal Ore" | "Sulfur Ore" => SCRIPTED_WORK_BATCH,
        "Charcoal" | "Cloth" | "Metal Fragments" => SCRIPTED_WORK_BATCH / 5,
        "Low Grade Fuel" => SCRIPTED_WORK_BATCH / 10,
        // What a stall sells for it is worth more to the body than a few of
        // it are to a work.
        "Junk" => RUNNER_BANK_AT,
        "Gears" | "Tech Trash" | "Rope" => 3,
        _ => 1,
    }
}

/// What an open work's quota asks of this body now (`ARC.md`): a feed once
/// the pack carries a walk's worth of something one still takes, else the
/// gathering of what one takes that is in view, or charcoal at its own
/// furnace. The work its base's next gear waits on (`held_by`) comes
/// first: that lighting is its own next step too. A work's quota is what a
/// Rust player's grind is for once the base stands, and it lights things
/// for the whole island.
pub fn work_run(s: &Summary) -> Option<(Goal, &'static str)> {
    // The finale has a playbook of its own (`crown_work`).
    let open =
        |w: &&WorkSense| w.state == sim_core::works::WORK_OPEN && w.needs_len > 0 && !w.finale;
    let works = &s.works[..usize::from(s.works_len)];
    let held = |w: &WorkSense| s.held_by == Some(w.name);
    let mut order = [usize::MAX; sim_core::limits::MAX_WORKS];
    let mut n = 0;
    for first in [true, false] {
        for (i, w) in works.iter().enumerate().filter(|(_, w)| open(w)) {
            if held(w) == first && n < order.len() {
                order[n] = i;
                n += 1;
            }
        }
    }
    for &i in &order[..n] {
        let w = &works[i];
        let feed = w.needs[..usize::from(w.needs_len)]
            .iter()
            .any(|(name, still)| {
                s.count_of(name.as_str()) >= work_batch(name.as_str()).min(*still).max(1)
            });
        if feed && s.offers(Goal::FeedWork) {
            return Some(if held(w) {
                (
                    Goal::FeedWork,
                    "scripted: feeding the work my next gear waits on",
                )
            } else {
                (
                    Goal::FeedWork,
                    "scripted: a walk's worth for an open work's quota",
                )
            });
        }
    }
    let room = s.free_slots > SCRIPTED_STASH_FREE_SLOTS;
    let smelts = s.furnace || s.team.lives_there;
    let looted = s.last.is_some_and(|r| r.goal == Goal::Loot);
    for &i in &order[..n] {
        let w = &works[i];
        for (name, _) in &w.needs[..usize::from(w.needs_len)] {
            let goal = match name.as_str() {
                "Wood" if s.trees.count > 0 => Goal::GatherWood,
                "Stone" if s.stone_nodes.count > 0 => Goal::GatherStone,
                "Metal Ore" if s.ore_nodes.count > 0 => Goal::GatherOre,
                "Cloth" if s.hemp.count > 0 => Goal::GatherHemp,
                // What the pack's own ore, fat or wood makes of it at a
                // furnace or by hand; else what that is made of, in view.
                "Charcoal" | "Metal Fragments" | "Low Grade Fuel" => {
                    let made = s.makes(name.as_str());
                    match (made, name.as_str()) {
                        (Some(c), _) => Goal::Craft(c),
                        (_, "Metal Fragments") if smelts && s.ore_nodes.count > 0 => {
                            Goal::GatherOre
                        }
                        // Fat with no cloth to go with it: hemp in view is
                        // nearer than the cloth off another animal.
                        (_, "Low Grade Fuel")
                            if s.count_of("Animal Fat") >= FUEL_FAT
                                && s.count_of("Cloth") == 0
                                && s.hemp.count > 0
                                && s.offers(Goal::GatherHemp) =>
                        {
                            Goal::GatherHemp
                        }
                        (_, "Low Grade Fuel") if s.offers(Goal::Hunt) => Goal::Hunt,
                        _ => continue,
                    }
                }
                // Parts lie in barrels and crates: a run for them turn about
                // with everything else.
                "Gears" | "Tech Trash" if !looted => Goal::Loot,
                _ => continue,
            };
            if (room || matches!(goal, Goal::Craft(_))) && s.offers(goal) {
                return Some(if held(w) {
                    (
                        goal,
                        "scripted: gathering for the work my next gear waits on",
                    )
                } else {
                    (goal, "scripted: gathering for an open work's quota")
                });
            }
        }
    }
    None
}

/// The wipe's last quarter of an hour, for an agent whose turn it is
/// (`agent::crown`): up to the crown, and there until its hour. Half its
/// health or more to set out; once up in its time it stands, hurt or not.
/// Up there before it, or not on its turn, it comes down like anyone.
fn crown_run(s: &Summary) -> Option<(Goal, &'static str)> {
    let c = &s.crown;
    if c.hold {
        return Some((Goal::Wait, "scripted: holding my place up here"));
    }
    let go = Goal::Go(c.name);
    (c.call && pct(s.hp, s.hp_max) >= CROWN_SET_OUT_HP_PCT && s.offers(go))
        .then_some((go, "scripted: going up for its hour"))
}

/// What the open crown asks of a body with a home (`work_run` for the last
/// day): up with a climb's worth of what it takes, whatever its job; else
/// what of it the pack can make, a stall sells for the junk it carries, or
/// the crates and vaults hold.
fn crown_work(s: &Summary) -> Option<(Goal, &'static str)> {
    let settled = s.milestone.settled() || s.team.lives_there;
    if !settled || s.crown.name == Name::EMPTY || s.crown.fed {
        return None;
    }
    if s.crown.load && s.offers(Goal::FeedWork) {
        return Some((Goal::FeedWork, "scripted: a load for the last day's work"));
    }
    let crown = s.works[..usize::from(s.works_len)]
        .iter()
        .find(|w| w.finale)?;
    for (name, _) in &crown.needs[..usize::from(crown.needs_len)] {
        if s.crown.keep_powder && name.as_str() == crate::agent::crown::POWDER {
            continue;
        }
        if let Some(name) = s.makes(name.as_str()) {
            return Some((Goal::Craft(name), "scripted: making what it takes"));
        }
    }
    let fed = pct(s.food, s.food_max).min(pct(s.water, s.water_max)) >= SCRIPTED_TRIP_METER_PCT;
    if !fed {
        return None;
    }
    let needs = &crown.needs[..usize::from(crown.needs_len)];
    if let Some(buy) = needs
        .iter()
        .map(|(name, _)| Goal::Buy(*name))
        .find(|&g| s.offers(g))
    {
        return Some((buy, "scripted: buying what it takes at the gate"));
    }
    // Parts and draughts come out of crates and the landmarks' vaults: a
    // run for them turn about with its own job, a guard's excepted.
    let looted = s.last.is_some_and(|r| r.goal == Goal::Loot);
    let guard = s.society.set && s.society.role == Role::Guard;
    let hidden = needs
        .iter()
        .any(|(n, _)| ["Tech Trash", "Bright Draught"].contains(&n.as_str()));
    (hidden && !looted && !guard && s.offers(Goal::Loot))
        .then_some((Goal::Loot, "scripted: looking for what it takes"))
}

pub fn pct(value: u16, max: u16) -> u32 {
    if max == 0 {
        100
    } else {
        u32::from(value) * 100 / u32::from(max)
    }
}

impl DecisionSource for Scripted {
    fn kind(&self) -> SourceKind {
        SourceKind::Scripted
    }

    fn plan_done(&self) -> u32 {
        self.plan_done
    }

    fn set_feared(&mut self, feared: bool) {
        self.feared = feared;
    }

    fn decide(&mut self, s: &Summary) -> Result<Choice, String> {
        self.hear(s);
        let done = self.plan.done(s);
        self.plan_done += u32::from(done.saturating_sub(self.plan_seen));
        self.plan_seen = self.plan_seen.max(done);
        let (goal, why) = self.pick(s);
        Ok(Choice {
            goal,
            confidence: 1.0,
            reason: Reason::from_text(why),
            input_tokens: 0,
            output_tokens: 0,
            say: std::mem::take(&mut self.say),
            code: self.code.take(),
        })
    }
}

impl Scripted {
    pub fn set_plan(&mut self, plan: Plan) {
        self.plan = plan;
        self.plan_seen = 0;
    }

    /// The playbook as this character plays it.
    pub fn with_knobs(knobs: Knobs) -> Self {
        Self {
            knobs,
            ..Self::default()
        }
    }

    pub fn set_knobs(&mut self, knobs: Knobs) {
        self.knobs = knobs;
    }

    /// Take orders on team chat from this agent too: the crew's leader.
    pub fn with_leader(mut self, leader: Option<protocol::Address>) -> Self {
        self.leader = leader;
        self
    }

    /// Take orders on team chat from this wallet only (and its crew's
    /// leader): the crew's commander, a person or an agent.
    pub fn with_commander(mut self, commander: Option<protocol::Address>) -> Self {
        self.commander = commander;
        self
    }

    /// What its team typed since it was last asked, read as orders
    /// (`agent::orders`), and whether someone near it asked to team up.
    /// A line it said itself or an agent said is never an order, except
    /// its crew leader's on team chat ([`Scripted::with_leader`]).
    fn hear(&mut self, s: &Summary) {
        if s.team.mates == 0 {
            self.standing = None;
            self.errand = None;
        }
        let role = s.society.set.then_some(s.society.role);
        let mates = &s.team.who[..usize::from(s.team.who_len).min(s.team.who.len())];
        let me = s.team.name.as_str().as_bytes();
        for line in s.heard.lines() {
            let named = |w: Option<protocol::Address>| {
                line.channel == protocol::Channel::Team
                    && !line.address.is_guest()
                    && w == Some(line.address)
            };
            let leader = named(self.leader) || named(self.commander);
            if line.me || (line.agent && !leader) {
                continue;
            }
            let text = line.text.as_bytes();
            match line.channel {
                // On the team for a run, or by an old invite: nobody's boss.
                protocol::Channel::Team if line.outsider && !leader => {}
                protocol::Channel::Team => {
                    // With a commander, only its line (and the crew
                    // leader's) is an order; a line may name who it is
                    // for, and that word is no order.
                    if self.commander.is_some() && !leader {
                        continue;
                    }
                    let Some(said) = orders::to_me(text, me, role, mates) else {
                        continue;
                    };
                    if let Some(code) = orders::code(text) {
                        self.code = Some(code);
                        self.reply("got the code");
                    }
                    match orders::order(said) {
                        Some(Order::Help) => self.reply(orders::HELP),
                        Some(Order::Follow) => {
                            self.standing = Some(Order::Follow);
                            self.errand = None;
                            self.reply("following you");
                        }
                        Some(Order::Stay) => {
                            self.standing = Some(Order::Stay);
                            self.errand = None;
                            self.reply("holding here");
                        }
                        Some(Order::Patrol) => {
                            self.standing = Some(Order::Patrol);
                            self.errand = None;
                            self.reply("on patrol");
                        }
                        Some(errand) => {
                            self.standing = None;
                            self.errand = Some(errand);
                        }
                        None => {}
                    }
                }
                protocol::Channel::Local => self.asked |= orders::asks_to_team(text),
                // Where a person's chat starts: asked of the whole island,
                // it is asked of whoever stands by them.
                protocol::Channel::Global => {
                    self.asked |= line.near && orders::wants_a_team(text);
                }
            }
        }
    }

    /// The next answer: on team chat, or out loud with no team.
    fn reply(&mut self, text: &str) {
        if let Some(line) = protocol::ChatText::sanitize(text.as_bytes()) {
            self.say = Say::Team(line.into());
        }
    }

    pub(crate) fn pick(&mut self, s: &Summary) -> (Goal, &'static str) {
        let k = self.knobs;
        // Out of the helicopter's sight before anything, for nothing answers
        // it, but a teammate there is still time to get up. Indoors the body
        // is seen to first; told to stay put, it stays, and only looks like
        // nobody.
        let mate_down = (1..=s.team.who_len)
            .map(Goal::ReviveMate)
            .find(|&g| s.offers(g));
        let told = self.standing == Some(Order::Stay);
        let heli = outing::heli(s).filter(|_| !told);
        let first = !s.abroad.sheltered && (mate_down.is_none() || outing::heli_here(s));
        if let Some(pick) = heli.filter(|_| first) {
            return pick;
        }
        // Survive now. The fight reflex answers blows on its own; the
        // policy only calls a retreat once staying would be the end.
        // From a wolf at its heels there is no going: the reflex stands.
        let threat = s.players.count > 0 || s.animals.count > 0;
        let mauled = s.threats().first().is_some_and(|t| {
            t.arms == Arms::Teeth && matches!(t.range, Range::Close | Range::Near)
        });
        let hp = pct(s.hp, s.hp_max);
        if s.hits > 0 && threat && !mauled && hp < k.flee_hp_pct && s.offers(Goal::Flee) {
            return (Goal::Flee, "scripted: badly hurt with a body in view");
        }
        // One it remembers killing it is here: a lesser wound is enough to
        // go, rather than bandage in front of them.
        if self.feared && hp < k.heal_hp_pct && s.offers(Goal::Flee) {
            return (Goal::Flee, "scripted: hurt, and one who killed me is here");
        }
        if hp < k.heal_hp_pct && s.threats_len == 0 && s.offers(Goal::Heal) {
            return (Goal::Heal, "scripted: hurt, and nobody about");
        }
        // A wound still bleeding mends nothing and drains on: a bandage
        // closes it (Rust's), whatever the bar says.
        if s.condition.bleeding() && s.threats_len == 0 && s.offers(Goal::Heal) {
            return (Goal::Heal, "scripted: bleeding, a bandage stops it");
        }
        // A teammate down in view and a syringe in the pack: up they come
        // before they bleed out (Rust's), ahead of anything of its own but
        // staying alive.
        if let Some(goal) = mate_down {
            return (
                goal,
                "scripted: my teammate is down, a syringe gets them up",
            );
        }
        if let Some(pick) = heli {
            return pick;
        }
        // Cold, and the cloth for something to wear on it: that keeps the
        // cold off wherever it goes next.
        let chilled = s.condition.cold_hurting || s.condition.cold_pct >= CHILLED_PCT;
        if let Some(name) = to_wear(s).filter(|_| chilled && s.threats_len == 0) {
            return (Goal::Craft(name), "scripted: cold, something to wear");
        }
        // Freezing (the cold eating a body already under the heal line), or
        // badly hurt with no meds: by a lit fire, Rust's answer to both. A
        // fire takes the chill away and its comfort mends a body to 80 % at
        // forty hp a minute; nothing mends in the cold. Bodies at a tenth of
        // their health were felling trees at dawn, the cold keeping them
        // there (2026-10-25 bench). A body with health to spare works on
        // through a cold hour, as a player does.
        let dressed = STAUNCHES.iter().any(|m| s.count_of(m) > 0);
        let freezing = s.condition.cold_hurting && hp < k.heal_hp_pct;
        if (freezing || (hp < k.flee_hp_pct && !dressed))
            && s.threats_len == 0
            && s.offers(Goal::Warm)
        {
            return (
                Goal::Warm,
                "scripted: cold or hurt, by a fire to warm and mend",
            );
        }
        // Badly hurt or bleeding with nothing to dress it and no fire to be
        // had: four cloth make a bandage, and that comes before the
        // sleeping bag the cloth was kept for.
        if (hp < k.flee_hp_pct || s.condition.bleeding()) && !dressed && s.threats_len == 0 {
            if let Some(name) = s.makes(STAUNCHES[0]) {
                return (Goal::Craft(name), "scripted: hurt, making a bandage");
            }
            if s.hemp.count > 0 && s.offers(Goal::GatherHemp) {
                return (Goal::GatherHemp, "scripted: hurt, cloth for a bandage");
            }
        }
        // The last quarter of an hour of the island: nothing at home is worth
        // it now.
        if let Some(pick) = crown_run(s) {
            return pick;
        }
        // Out of the Verdigris before it kills; the crown stands in it, and
        // its hour is worth it.
        if let Some(pick) = outing::green(s) {
            return pick;
        }
        // Home fought over: back inside, the fight met from there, then
        // the damage mended.
        if (s.home.attacked || s.team.home_attacked) && s.offers(Goal::Defend) {
            return (Goal::Defend, "scripted: home is under attack");
        }
        if let Some(pick) = outing::stray(s) {
            return pick;
        }
        // A raid done: home with what it took, before anyone comes after it.
        let raided = s
            .last
            .is_some_and(|r| r.goal == Goal::Raid && r.outcome == Outcome::Done);
        if raided && s.offers(Goal::GoHome) {
            return (Goal::GoHome, "scripted: home with the raid's take");
        }
        // A team (wire v108): say yes, and go to them when they are set on.
        if s.offers(Goal::JoinTeam) {
            return (Goal::JoinTeam, "scripted: a team invite is waiting");
        }
        // Its friend (`--friend`) on the island and not on its team: an
        // invite once they are in reach, else the walk to THE GATE, where
        // they know to find it.
        if s.friend.online && !s.friend.on_team {
            if s.friend.reachable && s.offers(Goal::Invite) {
                self.reply("invite sent: press Y");
                return (Goal::Invite, "scripted: my friend is here");
            }
            if s.offers(Goal::Meet) {
                return (Goal::Meet, "scripted: meeting my friend at THE GATE");
            }
        }
        // Not a village's: it takes nobody in and joins nobody, and its
        // offers to invite are for its own crew.
        if std::mem::take(&mut self.asked) && !s.society.set {
            if s.offers(Goal::Invite) {
                self.reply("invite sent: press Y");
                return (Goal::Invite, "scripted: a player asked to team up");
            }
            if s.team.mates == 0 {
                self.reply("come closer, or press N on me");
            }
        }
        // A turncoat whose hearth was taken: it waits to be taken on, and
        // once nobody has, walks to THE GATE to play alone.
        // It waits fed and watered: a low meter goes to the playbook below.
        let fed = pct(s.food, s.food_max) >= k.low_meter_pct
            && pct(s.water, s.water_max) >= k.low_meter_pct;
        match s.turn {
            Turn::Stray if fed && s.team.mates == 0 && s.offers(Goal::Wait) => {
                return (Goal::Wait, "scripted: a free hand, waiting to be taken on");
            }
            Turn::Lapsed if s.offers(Goal::Meet) => {
                return (
                    Goal::Meet,
                    "scripted: nobody took me on; to THE GATE, alone",
                );
            }
            _ => {}
        }
        // A society's farmer runs from fights, its teammates' too: the
        // guards are for that.
        let farmer = s.society.set && s.society.role == Role::Farmer;
        if s.team.mate_attacked && !farmer && s.offers(Goal::Follow) {
            return (Goal::Follow, "scripted: my teammate is under attack");
        }
        // A host leaves THE GATE for food or water only once it is nearly
        // out of it, and then fills up before it is back.
        let least = pct(s.food, s.food_max).min(pct(s.water, s.water_max));
        if least < SCRIPTED_HOST_OUT_PCT {
            self.stocking = true;
        } else if least >= SCRIPTED_HOST_FED_PCT {
            self.stocking = false;
        }
        let stocking = s.hosting && self.stocking;
        let low = if stocking {
            k.low_meter_pct.max(SCRIPTED_HOST_FED_PCT)
        } else if outing::under_way(s) {
            // It set out on what it had, and sees it through on that.
            k.low_meter_pct.min(SCRIPTED_HOST_OUT_PCT)
        } else {
            k.low_meter_pct
        };
        let bush = s.offers(Goal::Forage) && s.bushes.count > 0;
        if pct(s.water, s.water_max) < low {
            if s.offers(Goal::Drink) {
                return (Goal::Drink, "scripted: water is low");
            }
            // No sea in sight and no food known to carry water: eating is
            // how the body learns which of its food does.
            if s.offers(Goal::Eat) {
                return (
                    Goal::Eat,
                    "scripted: water is low, eating to find juicy food",
                );
            }
            if bush {
                return (Goal::Forage, "scripted: water is low, berries are in view");
            }
        }
        if pct(s.food, s.food_max) < low {
            if s.offers(Goal::Eat) {
                return (Goal::Eat, "scripted: food is low");
            }
            if s.offers(Goal::Cook) {
                return (Goal::Cook, "scripted: food is low, cook the raw meat");
            }
            if bush {
                return (Goal::Forage, "scripted: food is low, a bush is in view");
            }
        }
        // A host with nobody on its team: THE GATE, where newcomers come.
        // It eats and drinks what the walk brings in view (above): nobody
        // wakes with enough to set out fed.
        if s.hosting && !stocking && s.offers(Goal::Meet) {
            return (Goal::Meet, "scripted: waiting at THE GATE for a newcomer");
        }
        // Cold that costs health and no fire to be had: in under its own
        // roof, once the base has one, out of the rain and the wind that add
        // to it (`sim_core::exposure`).
        if s.condition.cold_hurting
            && hp < k.heal_hp_pct
            && s.milestone > Milestone::Upstairs
            && s.threats_len == 0
            && s.offers(Goal::GoHome)
        {
            if s.team.home_has_needs && s.offers(Goal::Deliver) {
                return (
                    Goal::Deliver,
                    "scripted: freezing, home for the makings of a fire",
                );
            }
            return (Goal::GoHome, "scripted: freezing, in under my roof");
        }
        // A teammate's word: a run or the walk home once, then a follow
        // or a hold until they say otherwise.
        if let Some(errand) = self.errand.take() {
            let (goal, said) = match errand {
                Order::Supply(goal) => (
                    goal,
                    match goal {
                        Goal::SupplyStone => "on it: stone",
                        Goal::SupplyOre => "on it: ore",
                        Goal::SupplyHemp => "on it: cloth",
                        _ => "on it: wood",
                    },
                ),
                Order::Defend => (Goal::Defend, "defending home"),
                Order::Run(g) => (
                    g,
                    if g == Goal::Loot {
                        "on it: loot"
                    } else {
                        "on it: the works"
                    },
                ),
                _ => (Goal::GoHome, "heading home"),
            };
            if s.offers(goal) {
                self.reply(said);
                return (goal, "scripted: a teammate asked");
            }
            self.reply(if goal.supplies() && s.team.home.count == 0 {
                "show me your box first"
            } else {
                "can't right now"
            });
        }
        match self.standing {
            Some(Order::Follow) if s.offers(Goal::Follow) => {
                return (Goal::Follow, "scripted: my teammate said follow");
            }
            Some(Order::Stay) if s.offers(Goal::Wait) => {
                return (Goal::Wait, "scripted: my teammate said stay");
            }
            Some(Order::Patrol) if s.offers(Goal::Patrol) => {
                return (Goal::Patrol, "scripted: my teammate said patrol");
            }
            _ => {}
        }
        // On its friend's team, the team's code given it and the team's
        // cupboard known: onto the cupboard's crew. Conservative on purpose:
        // nothing else makes the scripted policy reach for a cupboard.
        if s.friend.on_team && s.team.code && s.offers(Goal::Authorize) {
            return (Goal::Authorize, "scripted: onto my friend's cupboard");
        }
        // A turncoat taken on, its new team's code given it: onto their
        // cupboard, to work their base.
        if s.turn == Turn::Taken && s.team.code && s.offers(Goal::Authorize) {
            return (Goal::Authorize, "scripted: onto my new crew's cupboard");
        }
        // The plan its mind left for the turns it plays alone: the first
        // step not yet done, while it is on offer.
        if let Some(goal) = self.plan.next(s) {
            return (goal, "scripted: the plan my mind left");
        }
        if let Some(pick) = outing::last_minutes(s) {
            return pick;
        }
        // A society (`agent::society`): the crew comes together at THE GATE
        // before anything else — its founder invites each crewmate who walks
        // up, the rest go there to be invited.
        if let Some(pick) = founding(s) {
            return pick;
        }
        // Hungry or thirsty with nothing to hand (the low meter above asks
        // that first): food before anything else it was going to do.
        // One that is out for a convoy or a crate sees it through first.
        let hungry = if outing::under_way(s) {
            low
        } else if s.society.set {
            HUNGRY_PCT
        } else {
            LONE_HUNGRY_PCT
        };
        if least < hungry && s.threats_len == 0 {
            if let Some(pick) = find_food(s) {
                return pick;
            }
        }
        // At THE GATE with nothing to eat on it: a few cobs for the road.
        let at_gate = s
            .gate
            .is_some_and(|g| matches!(g.distance, Distance::Here | Distance::Near));
        if let Some(buy) = stall_food(s).filter(|_| at_gate && s.threats_len == 0) {
            return (buy, "scripted: something to eat for the road");
        }
        // What it died holding is worth a walk while nobody is about: the
        // offer says it is near and no one dangerous is in view.
        if s.offers(Goal::Recover) {
            return (
                Goal::Recover,
                "scripted: my backpack is near and nobody is about",
            );
        }
        // Home quiet but damaged: mended once the body is seen to.
        if s.offers(Goal::Defend) {
            return (Goal::Defend, "scripted: home is damaged");
        }
        // What the whole island was told of, when it is this body's to go for.
        if let Some(pick) = outing::out(s) {
            return pick;
        }
        // A teammate wandering off is caught up with; near them, the work
        // goes on.
        // In a society only a crewmate with no home yet keeps up with the
        // team (its founder first): a founder leads, and a crewmate that
        // lives in the base has its own work.
        let keeps_up =
            !s.society.set || (s.society.role != Role::Founder && s.team.home.count == 0);
        if keeps_up && s.offers(Goal::Follow) && f32::from(s.team.awake.nearest_m) > k.follow_m {
            return (Goal::Follow, "scripted: catching up with my teammate");
        }
        // A heartbeat with no urgent need lets a working goal finish: the
        // rotation below is for choosing a new one, not for abandoning a
        // tree half felled.
        // A crewmate that has caught up with its founder has work to do
        // there, not a founder to stand beside.
        let caught_up = |goal: Goal| {
            s.society.set && goal == Goal::Follow && f32::from(s.team.awake.nearest_m) <= k.follow_m
        };
        // Nor does a host out of food stand on at THE GATE.
        let over = |goal: Goal| caught_up(goal) || (stocking && goal == Goal::Meet);
        if let Some(current) = s.current.filter(|c| s.offers(c.goal) && !over(c.goal)) {
            return (current.goal, "scripted: keep going");
        }
        // Better tools first, named by the controller's own tool ladders.
        for ladder in [crate::explorer::TREE_TOOLS, crate::explorer::NODE_TOOLS] {
            let owned = ladder.iter().position(|t| s.count_of(t) > 0);
            for (rank, tool) in ladder.iter().enumerate() {
                if owned.is_some_and(|o| o <= rank) {
                    break;
                }
                if let Some(name) = s.makes(tool) {
                    return (Goal::Craft(name), "scripted: a better tool is craftable");
                }
            }
        }
        // A crewmate's cloth is its own once its bag is down: nobody works bare
        // who can help it. A builder's is the base's first (a second bag, then
        // its own armour), and it dresses early only against the cold.
        let crewmate = s.society.set && s.society.role != Role::Founder;
        let free = crewmate && s.bags > 0 && s.threats_len == 0;
        if let Some(name) = to_wear(s).filter(|_| free) {
            return (Goal::Craft(name), "scripted: something to wear");
        }
        // With stone tools in hand, somewhere to wake that is not the beach:
        // a sleeping bag, crafted and put down where it works.
        let tooled = [crate::explorer::TREE_TOOLS, crate::explorer::NODE_TOOLS]
            .iter()
            .all(|ladder| ladder[..ladder.len() - 1].iter().any(|t| s.count_of(t) > 0));
        if tooled && s.bags == 0 {
            if s.offers(Goal::Bag) {
                return (Goal::Bag, "scripted: put a sleeping bag down");
            }
            if s.count_of(BAG_ITEM) == 0 {
                if let Some(name) = s.makes(BAG_ITEM) {
                    return (Goal::Craft(name), "scripted: a sleeping bag is craftable");
                }
                // Not craftable for want of cloth, unless it is for want of
                // room, which hemp does not make.
                if s.offers(Goal::GatherHemp) && s.hemp.count > 0 && s.free_slots > 1 {
                    return (Goal::GatherHemp, "scripted: cloth for a sleeping bag");
                }
            }
        }
        // A host short of either looks for it before any other work: a bush
        // where there is none in view, then farther afield.
        if stocking {
            let looked = s
                .last
                .is_some_and(|r| r.goal == Goal::Forage && r.outcome != Outcome::Done);
            let goal = if looked { Goal::Explore } else { Goal::Forage };
            if s.offers(goal) {
                return (goal, "scripted: food and water before THE GATE");
            }
        }
        // The island's last day: a load for the crown before any job at home.
        // One that is a person's comes to it after their chest, below.
        if let Some(pick) = crown_work(s).filter(|_| s.crown.free) {
            return pick;
        }
        // A base whose boxes are full gets another before anything more is
        // hauled to it.
        if let Some(pick) = more_room(s) {
            return pick;
        }
        // A crewmate's job, once it lives in the crew's base.
        if let Some(pick) = society_work(s) {
            return pick;
        }
        // On a team, with the chest it saw a teammate at: fill it. A pack
        // getting full goes in; else a supply run of what it holds least
        // of, wood or stone, while the boxes hold less of it than a crew's
        // farmer aims for (`FARM_AIMS`): past that the chest is full enough,
        // and the work a teammate does is the rest of this playbook.
        if s.team.home.count > 0 {
            if s.offers(Goal::Deliver)
                && (s.free_slots <= SCRIPTED_DELIVER_FREE || s.team.home_has_needs)
            {
                return (
                    Goal::Deliver,
                    "scripted: home to put things away and stock up",
                );
            }
            let held = |name: &str| -> u32 {
                s.home_holds()
                    .iter()
                    .filter(|(n, _)| n.as_str() == name)
                    .map(|(_, c)| *c)
                    .sum()
            };
            let aim = |name: &str| {
                FARM_AIMS
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map_or(0, |&(_, a)| a)
            };
            let mut runs = [
                (Goal::SupplyWood, held("Wood"), aim("Wood")),
                (Goal::SupplyStone, held("Stone"), aim("Stone")),
            ];
            runs.sort_by_key(|r| r.1);
            if let Some((goal, ..)) = runs
                .into_iter()
                .find(|&(goal, held, aim)| held < aim && s.offers(goal))
            {
                return (goal, "scripted: a supply run for the team's chest");
            }
        }
        if let Some(pick) = crown_work(s) {
            return pick;
        }
        // THE GATE and the works, once its own base is done or it lives in
        // the team's (before then the junk and the walk are the base's): a
        // metal tool it can buy is bought, surplus is sold, and plenty goes
        // to the works, which unlock things for everyone.
        if s.milestone.settled() || s.team.lives_there {
            for tool in ["Metal Hatchet", "Metal Pickaxe"] {
                if let Some(goal) = Name::new(tool.as_bytes())
                    .map(Goal::Buy)
                    .filter(|g| s.offers(*g) && s.count_of(tool) == 0)
                {
                    return (goal, "scripted: a metal tool at the gate");
                }
            }
            // A walk's worth of what an open work still takes goes in
            // before any of it is sold: a work lights things for everyone,
            // and SALVAGE pays four junk for a thousand wood.
            if let Some(feed) = work_run(s).filter(|(g, _)| *g == Goal::FeedWork) {
                return feed;
            }
            for name in ["Wood", "Stone"] {
                if let Some(goal) = Name::new(name.as_bytes())
                    .map(Goal::Sell)
                    .filter(|g| s.offers(*g) && s.count_of(name) >= 2 * k.plenty)
                {
                    return (goal, "scripted: selling the surplus at the gate");
                }
            }
            // The ancients, the same way: a card it carries opens its door
            // (the room's crates are a loot run's), a lock whose answer it
            // read is turned to it, and a stone near it is read.
            for (goal, why) in [
                (Goal::SwipeCard, "scripted: a keycard for its door"),
                (Goal::SolveLock, "scripted: a lock whose answer it read"),
                (Goal::ReadStone, "scripted: a stone it has not read"),
            ] {
                if s.offers(goal) {
                    return (goal, why);
                }
            }
        }
        // Home chores: the box holds what the base needs, the cupboard runs
        // low, or the pack is nearly full.
        if tooled
            && s.offers(Goal::Stash)
            && (s.take_out || s.feed || s.free_slots <= k.stash_free_slots)
        {
            return (Goal::Stash, "scripted: home to the box and the cupboard");
        }
        // A pack still full after that is full of what the box has enough
        // of: a load of it goes to SALVAGE.
        if s.free_slots <= k.stash_free_slots {
            for name in ["Wood", "Stone"] {
                let sell = Name::new(name.as_bytes()).map(Goal::Sell);
                if let Some(goal) = sell.filter(|g| s.count_of(name) >= SELL_LEAST && s.offers(*g))
                {
                    return (goal, "scripted: a full pack, selling the surplus");
                }
            }
        }
        // Night, and a base worth breaking into is known: what it holds is
        // worth more than another hour of gathering.
        // How it raids is its character's (`Knobs::raid`): the honest
        // never, the greedy and ambitious whenever a base is worth it.
        let raid_now = match k.raid {
            RaidWhen::Never => false,
            RaidWhen::Night => s.night,
            RaidWhen::Any => true,
        };
        if raid_now && s.offers(Goal::Raid) {
            return (Goal::Raid, "scripted: night, and a base worth raiding");
        }
        // Raw meat off a kill is no food until it is cooked.
        if s.offers(Goal::Cook) {
            return (Goal::Cook, "scripted: cook the raw meat");
        }
        // Salvage the base does not want whole is junk for research and
        // fragments for the base, at its own recycler.
        if s.offers(Goal::Recycle) {
            return (Goal::Recycle, "scripted: recycle the salvage");
        }
        // A found thing it has no blueprint for, and the junk: paper at a
        // research table, so it can make its own from then on. In passing,
        // with THE GATE within a walk, or once a bag is down and the base
        // has its doors: a fresh body's trip across the island to research
        // cost it its bag (2026-10-18).
        let settled = s.bags > 0 && s.milestone > Milestone::Doors;
        let gate_close = s
            .gate
            .is_some_and(|g| matches!(g.distance, Distance::Here | Distance::Near | Distance::Mid));
        // Not while the base wants the junk: paper for a found torch cost a
        // founder the workbench three times over.
        let spent = s
            .needs()
            .iter()
            .any(|(n, _)| STALL_SOLD.contains(&n.as_str()));
        if (gate_close || settled) && !spent && s.offers(Goal::Research) {
            return (Goal::Research, "scripted: research what it found");
        }
        // Gears enough for a recycler and some over for it to take apart,
        // and none to take them to: one is made at the bench.
        if tooled
            && s.count_of("Gears") >= SCRIPTED_RECYCLER_GEARS
            && s.count_of(RECYCLER_ITEM) == 0
            && !s.recycler_near
        {
            if let Some(name) = s.makes(RECYCLER_ITEM) {
                return (Goal::Craft(name), "scripted: a recycler for the gears");
            }
        }
        // Then arms, once stone tools make gathering cheap and home's chores
        // are seen to (the bag's cloth first): a spear, a bow and arrows for
        // it, and bandages. Gear decides early fights.
        let started = [crate::explorer::TREE_TOOLS, crate::explorer::NODE_TOOLS]
            .iter()
            .any(|ladder| ladder[..ladder.len() - 1].iter().any(|t| s.count_of(t) > 0));
        // While the bag is still to be made, its cloth is not spent on a bow
        // or bandages: only the spear, which takes none, goes first. The
        // base's own bag (its doors milestone) counts, and so does any cloth
        // the base is short of: no container pays it, so cloth spent before
        // then is a walk to the hemp.
        let bag_wanted = tooled
            && ((s.bags == 0 && s.count_of(BAG_ITEM) == 0)
                || s.milestone <= Milestone::Doors
                || s.needs().iter().any(|(n, _)| n.as_str() == "Cloth"));
        if started {
            let [(spear, ..), ..] = crate::agent::loadout::ARM_UP;
            for (item, want, needs) in crate::agent::loadout::ARM_UP {
                if s.count_of(item) >= want
                    || needs.is_some_and(|n| s.count_of(n) == 0)
                    || crate::agent::loadout::outclassed(item, |b| s.count_of(b) > 0)
                    || (bag_wanted && item != spear)
                {
                    continue;
                }
                if let Some(name) = s.makes(item) {
                    return (Goal::Craft(name), "scripted: arming up");
                }
            }
        }
        // Satchels for the raids, once the bench makes them.
        if s.count_of(SATCHEL_ITEM) < k.satchels {
            if let Some(name) = s.makes(SATCHEL_ITEM) {
                return (Goal::Craft(name), "scripted: satchels for a raid");
            }
        }
        // Ore in the pack and its own furnace standing: smelted, a batch at
        // a time (the craft walks home to it).
        if s.furnace {
            for (ore, out) in SMELTS {
                if s.count_of(ore) == 0 {
                    continue;
                }
                if let Some(name) = s.makes(out) {
                    return (Goal::Craft(name), "scripted: smelt the ore at my furnace");
                }
            }
        }
        // Then a home and its stations: the next milestone's materials,
        // gathered where they are in view, then the building. What the pack
        // can make of what it holds is made (fuel, fragments at the
        // furnace); what it comes down to is gathered, hunted or looted.
        // Short of something nobody can see, it builds what the pack pays
        // for, and otherwise looks round.
        if tooled && s.milestone != Milestone::Done {
            if s.needs_len == 0 && s.offers(Goal::Build) {
                return (Goal::Build, "scripted: build the next part of the base");
            }
            for (name, _) in s.needs() {
                if let Some(name) = s.makes(name.as_str()) {
                    return (Goal::Craft(name), "scripted: make what the base needs");
                }
            }
            // What a stall sells ready made, before its makings: fuel is
            // twelve junk there, and two pigs' fat out here.
            if let Some(pick) = errand(s).filter(|(g, _)| matches!(g, Goal::Buy(_))) {
                return pick;
            }
            let raw = if s.raw_len > 0 { s.raw() } else { s.needs() };
            let gate_close = s.gate.is_some_and(|g| {
                matches!(g.distance, Distance::Here | Distance::Near | Distance::Mid)
            });
            let provisioned = pct(s.food, s.food_max) >= SCRIPTED_TRIP_METER_PCT
                && pct(s.water, s.water_max) >= SCRIPTED_TRIP_METER_PCT;
            // The first thing the base needs that lies about somewhere but
            // not in view: what to go and look for, rather than gathering
            // what is in view and not needed.
            let mut search = None;
            for (name, _) in raw {
                let (goal, seen) = match name.as_str() {
                    "Wood" => (Goal::GatherWood, s.trees.count > 0),
                    "Stone" => (Goal::GatherStone, s.stone_nodes.count > 0),
                    "Cloth" => (Goal::GatherHemp, s.hemp.count > 0),
                    "Metal Ore" | "Sulfur Ore" => (Goal::GatherOre, s.ore_nodes.count > 0),
                    // An animal's harvest: fat, leather and bone.
                    "Animal Fat" | "Leather" | "Bone Fragments" => {
                        (Goal::Hunt, s.animals.count > 0)
                    }
                    _ => (Goal::Loot, false),
                };
                if seen && s.offers(goal) {
                    return (goal, "scripted: materials for the base");
                }
                // No hemp in view: a carcass pays cloth too (Rust's).
                if name.as_str() == "Cloth" && s.animals.count > 0 && s.offers(Goal::Hunt) {
                    return (Goal::Hunt, "scripted: cloth off an animal for the base");
                }
                let gathers = matches!(
                    goal,
                    Goal::GatherWood | Goal::GatherStone | Goal::GatherOre | Goal::GatherHemp
                );
                if gathers && search.is_none() && s.offers(goal) {
                    search = Some(goal);
                }
                // What the base is short of and THE GATE sells is bought
                // there for the junk the pack carries anyway: fragments,
                // fuel, rope, gears, cloth. What lies about everywhere (wood,
                // stone, ore) only with the gate close: from across the
                // island that walk passes a hundred nodes. And no trip while
                // food or water runs low: the walk passes nothing to eat or
                // drink (water fell to 30 % on the gate road, 2026-10-18).
                let gatherable =
                    matches!(name.as_str(), "Wood" | "Stone" | "Metal Ore" | "Sulfur Ore");
                if (!gatherable || gate_close) && provisioned && s.offers(Goal::Buy(*name)) {
                    return (
                        Goal::Buy(*name),
                        "scripted: buy what the base needs at the gate",
                    );
                }
                // Short of junk with a pack of wood or stone past what it
                // keeps: SALVAGE takes the surplus for junk. A body sat on a
                // blueprint for hours, 120 junk short, carrying 3,000 of
                // each (2026-10-25 bench).
                if name.as_str() == crate::agent::gate::JUNK && gate_close && provisioned {
                    for stuff in ["Wood", "Stone"] {
                        let surplus =
                            !s.stock_low(stuff) && s.count_of(stuff) >= 2 * SCRIPTED_WORK_BATCH;
                        let sell = Name::new(stuff.as_bytes()).map(Goal::Sell);
                        if let Some(goal) = sell.filter(|g| surplus && s.offers(*g)) {
                            return (goal, "scripted: selling the surplus for the junk I need");
                        }
                    }
                }
                if !s.offers(Goal::Build) && !gatherable {
                    if let Some(pick) = raise_junk(s) {
                        return pick;
                    }
                }
                // A loot run is a long way to go: what the pack already
                // pays for goes up first.
                if LOOTED.contains(&name.as_str()) && s.offers(Goal::Loot) && !s.offers(Goal::Build)
                {
                    return (Goal::Loot, "scripted: loot for what the base needs");
                }
            }
            if s.offers(Goal::Build) {
                return (Goal::Build, "scripted: build what the pack pays for");
            }
            // Short of something that lies about but none in view: look
            // round for it, then farther afield, the way a player goes to
            // where the ore is rather than felling trees they do not need.
            if let Some(goal) = search {
                let looked = s
                    .last
                    .is_some_and(|r| r.goal == goal && r.outcome == Outcome::Failed(Why::NotFound));
                if !looked {
                    return (goal, "scripted: looking for what the base needs");
                }
                if let Some(pick) = raise_junk(s) {
                    return pick;
                }
                if s.offers(Goal::Explore) {
                    return (
                        Goal::Explore,
                        "scripted: farther afield for what the base needs",
                    );
                }
            }
        }
        // Everything made: a metal door in a wooden one's place, once the
        // fragments are spare.
        if tooled && s.offers(Goal::Build) {
            return (Goal::Build, "scripted: the spare pays for a better door");
        }
        // A barrel or a crate close by is worth the detour.
        if tooled && s.offers(Goal::Loot) && s.loot.count > 0 && s.loot.nearest_m <= k.loot_near_m {
            return (Goal::Loot, "scripted: a barrel or crate is near");
        }
        // Its own base and gear done, or the rest waiting on a work: what a
        // player does then. A loot run for the junk and parts that research
        // and the gate's stalls take, turn about with the works' quotas,
        // which light the next unlock for everyone.
        let settled = tooled && (s.milestone.settled() || s.team.lives_there);
        let provisioned = pct(s.food, s.food_max) >= SCRIPTED_TRIP_METER_PCT
            && pct(s.water, s.water_max) >= SCRIPTED_TRIP_METER_PCT;
        let looted = s.last.is_some_and(|r| r.goal == Goal::Loot);
        if settled && provisioned && !looted && s.offers(Goal::Loot) {
            return (Goal::Loot, "scripted: a loot run for junk and parts");
        }
        if settled {
            if let Some(pick) = work_run(s) {
                return pick;
            }
        }
        // Topping up the stock at home, a stuff in view that the pack and
        // the boxes hold less of than the playbook keeps
        // ([`SCRIPTED_RESERVE`]), while the pack keeps room for what the base
        // and its benches make: a pack full of everything makes nothing.
        // Past the reserve nothing is gathered for its own sake.
        let room = s.free_slots > k.stash_free_slots;
        let order = [
            Goal::GatherWood,
            Goal::GatherStone,
            Goal::GatherWood,
            Goal::GatherOre,
        ];
        let smelts = s.furnace || s.team.lives_there;
        // A body without its stone tools (a fresh one, or one that died
        // with them) wants their wood and stone in its own pack, whatever
        // its box holds: the box is across the island, the tools are not.
        let want =
            |name: &str| s.stock_low(name) || (!tooled && s.count_of(name) < SCRIPTED_TOOL_KIT);
        let seen = |g: Goal| match g {
            Goal::GatherWood => s.trees.count > 0 && want("Wood"),
            Goal::GatherStone => s.stone_nodes.count > 0 && want("Stone"),
            Goal::GatherOre => s.ore_nodes.count > 0 && smelts && s.stock_low("Metal Ore"),
            _ => false,
        };
        for step in 0..order.len() {
            let goal = order[(self.rotation as usize + step) % order.len()];
            if room && s.offers(goal) && seen(goal) {
                self.rotation = self.rotation.wrapping_add(step as u8 + 1);
                return (
                    goal,
                    "scripted: the stock at home is low, and some is in view",
                );
            }
        }
        // Topping up food from a bush, with the same room kept.
        if room && s.offers(Goal::Forage) && s.bushes.count > 0 && pct(s.food, s.food_max) < 100 {
            return (Goal::Forage, "scripted: a bush is in view");
        }
        // Nothing wanted in view and things to put away: home with them,
        // rather than wandering the island with a pack of loot.
        if tooled && settled && s.offers(Goal::Stash) && s.home.distance != Distance::Here {
            return (
                Goal::Stash,
                "scripted: nothing wanted here, home to put things away",
            );
        }
        (Goal::Explore, "scripted: nothing useful in view")
    }
}

/// Recent goals, oldest first, in fixed storage.
#[derive(Clone, Copy, Debug)]
pub struct History {
    reports: [Option<Report>; GOAL_HISTORY],
    head: usize,
    len: usize,
}

impl Default for History {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl History {
    pub const EMPTY: Self = Self {
        reports: [None; GOAL_HISTORY],
        head: 0,
        len: 0,
    };

    pub fn push(&mut self, report: Report) {
        if self.len == GOAL_HISTORY {
            self.head = (self.head + 1) % GOAL_HISTORY;
            self.len -= 1;
        }
        self.reports[(self.head + self.len) % GOAL_HISTORY] = Some(report);
        self.len += 1;
    }

    pub fn iter(&self) -> impl Iterator<Item = Report> + '_ {
        (0..self.len).filter_map(move |i| self.reports[(self.head + i) % GOAL_HISTORY])
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_parses_strictly_and_a_place_says_its_metres() {
        assert_eq!(Goal::named("gather_wood"), Some(Goal::GatherWood));
        assert!(matches!(
            Goal::named("craft:Stone Hatchet"),
            Some(Goal::Craft(_))
        ));
        assert_eq!(Goal::named("fly"), None);
        assert_eq!(Plan::parse(&Value::Null), Ok(None));
        assert_eq!(Plan::parse(&json!([])).unwrap().unwrap().len(), 0);
        let p = Plan::parse(
            &json!([{"goal": "gather_wood", "until": {"item": "Wood", "count": 1515}},
            {"goal": "build"}]),
        )
        .unwrap()
        .unwrap();
        assert_eq!(p.len(), 2);
        assert!(Plan::parse(&json!([{"goal": "fly"}])).is_err());
        assert!(Plan::parse(&json!([{"goal": "build", "until": {"item": "Wood"}}])).is_err());
        assert!(Plan::parse(&json!(vec![json!({"goal": "build"}); PLAN_STEPS + 1])).is_err());
        let place = Place::at(123.4, 2);
        assert_eq!(
            (place.distance, place.json()["metres"].as_u64()),
            (Distance::Mid, Some(120))
        );
    }

    fn name(s: &str) -> Name {
        Name::new(s.as_bytes()).unwrap()
    }

    #[test]
    fn labels_round_trip_only_through_offered_goals() {
        let hatchet = Goal::Craft(name("Stone Hatchet"));
        let mut s = Summary::EMPTY;
        for g in Goal::FIXED {
            s.offer(g);
        }
        s.offer(hatchet);
        assert_eq!(hatchet.label().as_str(), "craft:Stone Hatchet");
        for g in s.options() {
            assert_eq!(Goal::parse(g.label().as_str(), s.options()), Some(*g));
        }
        assert_eq!(Goal::parse("craft:Metal Pickaxe", s.options()), None);
        assert_eq!(Goal::parse("teleport", s.options()), None);
        assert_eq!(Goal::parse("gather_wood", &[Goal::Explore]), None);
        assert!(Name::new(b"").is_none() && Name::new(b"bad\nname").is_none());
        assert!(Name::new(&[b'x'; MAX_ITEM_NAME_BYTES + 1]).is_none());
    }

    /// A hold is one template on offer, filled in with its seconds.
    #[test]
    fn a_hold_is_a_template_filled_in_with_seconds() {
        assert_eq!(HOLD_ANY.label().as_str(), "hold:<seconds>");
        assert_eq!(Goal::Hold(20).label().as_str(), "hold:20");
        assert_eq!(Goal::named("hold:20"), Some(Goal::Hold(20)));
        assert_eq!(Goal::named("hold:0"), None);
        assert_eq!(Goal::named("hold:31"), None);
        let mut s = Summary::EMPTY;
        assert_eq!(Goal::parse("hold:20", s.options()), None, "not offered");
        s.offer(HOLD_ANY);
        assert_eq!(Goal::parse("hold:20", s.options()), Some(Goal::Hold(20)));
        assert!(s.offers(Goal::Hold(5)));
        // A follow after one teammate is by slot, from 1, never a name.
        assert_eq!(Goal::FollowMate(2).label().as_str(), "follow:m2");
        assert_eq!(Goal::named("follow:m2"), Some(Goal::FollowMate(2)));
        for bad in ["follow:m0", "follow:m9", "follow:Ash", "follow:2"] {
            assert_eq!(Goal::named(bad), None, "{bad}");
        }
        assert_eq!(Goal::named("follow"), Some(Goal::Follow));
        assert_eq!(Goal::named("reach:m3"), Some(Goal::ReachMate(3)));
        // A heal on one teammate, by slot; the plain heal is one's own.
        assert_eq!(Goal::HealMate(2).label().as_str(), "heal:m2");
        assert_eq!(Goal::HealMate(2).key(), "heal");
        assert_eq!(Goal::named("heal:m2"), Some(Goal::HealMate(2)));
        assert_eq!(Goal::named("heal"), Some(Goal::Heal));
        for bad in ["heal:m0", "heal:m9", "heal:Ash", "heal:2"] {
            assert_eq!(Goal::named(bad), None, "{bad}");
        }
        let mut s = Summary::EMPTY;
        assert_eq!(Goal::parse("heal:m2", s.options()), None, "not offered");
        s.offer(Goal::HealMate(2));
        assert_eq!(Goal::parse("heal:m2", s.options()), Some(Goal::HealMate(2)));
        assert_eq!(Goal::parse("heal:m1", s.options()), None);
        assert_eq!(Goal::named("follow:n1"), Some(Goal::FollowNear(1)));
        assert_eq!(Goal::named("follow:n5"), None, "past NEAR_MAX");
        // A give to a slot: one form per teammate, filled in with the item.
        let wood = Name::new(b"Wood").unwrap();
        let form = Goal::GiveMate(2, Name::EMPTY);
        assert_eq!(form.label().as_str(), "give:m2:<item>");
        assert_eq!(Goal::named("give:m2:<item>"), Some(form));
        assert_eq!(Goal::GiveMate(2, wood).label().as_str(), "give:m2:Wood");
        assert_eq!(
            Goal::named("give:Wood"),
            Some(Goal::Give(wood)),
            "the plain give"
        );
        let mut s = Summary::EMPTY;
        assert_eq!(
            Goal::parse("give:m2:Wood", s.options()),
            None,
            "not offered"
        );
        s.offer(form);
        assert_eq!(
            Goal::parse("give:m2:Wood", s.options()),
            Some(Goal::GiveMate(2, wood))
        );
        assert_eq!(
            Goal::parse("give:m2:<item>", s.options()),
            None,
            "the form is no answer"
        );
        assert_eq!(
            Goal::parse("give:m1:Wood", s.options()),
            None,
            "another slot"
        );
        // A revive and a bag give, by slot; a repair stands alone.
        assert_eq!(Goal::ReviveMate(2).label().as_str(), "revive:m2");
        assert_eq!(Goal::GiveBag(3).label().as_str(), "give_bag:m3");
        assert_eq!(Goal::named("revive:m2"), Some(Goal::ReviveMate(2)));
        assert_eq!(Goal::named("give_bag:m3"), Some(Goal::GiveBag(3)));
        assert_eq!(Goal::named("repair"), Some(Goal::Repair));
        for bad in [
            "revive:m0",
            "revive:m9",
            "revive",
            "give_bag:Ash",
            "give_bag",
        ] {
            assert_eq!(Goal::named(bad), None, "{bad}");
        }
        let mut s = Summary::EMPTY;
        assert_eq!(Goal::parse("revive:m2", s.options()), None, "not offered");
        s.offer(Goal::ReviveMate(2));
        s.offer(Goal::GiveBag(1));
        assert_eq!(
            Goal::parse("revive:m2", s.options()),
            Some(Goal::ReviveMate(2))
        );
        assert_eq!(
            Goal::parse("give_bag:m1", s.options()),
            Some(Goal::GiveBag(1))
        );
        assert_eq!(Goal::parse("give_bag:m2", s.options()), None);
        assert!(Plan::parse(&json!([{"goal": "revive:m1"}])).is_ok());
        // A give is a live answer, never a plan step; so is a bag's.
        assert!(Plan::parse(&json!([{"goal": "give_bag:m1"}]))
            .unwrap_err()
            .contains("live answer"));
        for give in ["give:Wood", "give:m2:Wood"] {
            let plan = json!([{"goal": give}]);
            assert!(
                Plan::parse(&plan).unwrap_err().contains("live answer"),
                "{give}"
            );
        }
    }

    /// The social verbs' labels: `give:<item>` names the item as a craft
    /// does, `authorize` stands alone, and both parse only when offered.
    #[test]
    fn give_and_authorize_labels_parse_only_as_offered() {
        let wood = Goal::Give(name("Wood"));
        assert_eq!(wood.label().as_str(), "give:Wood");
        assert_eq!(wood.key(), "give");
        assert_eq!(Goal::Authorize.label().as_str(), "authorize");
        assert_eq!(Goal::named("give:Wood"), Some(wood));
        assert_eq!(Goal::named("authorize"), Some(Goal::Authorize));
        assert_eq!(Goal::named("give:"), None, "a give names an item");
        assert!(Goal::FIXED.contains(&Goal::Authorize));
        assert!(!wood.describe().is_empty() && wood.describe().contains("Wood"));
        assert!(!Goal::Authorize.describe().is_empty());

        let mut s = Summary::EMPTY;
        assert_eq!(Goal::parse("give:Wood", s.options()), None);
        assert_eq!(Goal::parse("authorize", s.options()), None);
        s.offer(wood);
        s.offer(Goal::Authorize);
        assert_eq!(Goal::parse("give:Wood", s.options()), Some(wood));
        assert_eq!(Goal::parse("authorize", s.options()), Some(Goal::Authorize));
        assert_eq!(
            Goal::parse("give:Stone", s.options()),
            None,
            "only an item the pack was offered for"
        );
        assert_eq!(Goal::parse("give", s.options()), None);

        // Every fixed goal, every item given and every other templated
        // offer fit in one request at once.
        let mut full = Summary::EMPTY;
        for g in Goal::FIXED {
            full.offer(g);
        }
        for i in 0..SUMMARY_ITEMS {
            full.offer(Goal::Give(name(&format!("Item {i}"))));
        }
        assert_eq!(
            full.options().len(),
            Goal::FIXED.len() + SUMMARY_ITEMS,
            "a give per pack item has its own room in MAX_OPTIONS"
        );
    }

    /// The scripted policy authorizes conservatively: only on its friend's
    /// team, with the team's code given it, and only when it is offered.
    #[test]
    fn the_scripted_policy_authorizes_only_on_its_friends_team_with_the_code() {
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        (s.food_max, s.water_max, s.food, s.water) = (100, 100, 100, 100);
        s.free_slots = 20;
        s.offer(Goal::Explore);
        s.offer(Goal::Authorize);
        assert_ne!(scripted.decide(&s).unwrap().goal, Goal::Authorize, "alone");
        s.friend = FriendSense {
            set: true,
            online: true,
            on_team: true,
            ..FriendSense::NONE
        };
        assert_ne!(
            scripted.decide(&s).unwrap().goal,
            Goal::Authorize,
            "no code given"
        );
        s.team.code = true;
        assert_eq!(scripted.decide(&s).unwrap().goal, Goal::Authorize);
        s.withdraw(Goal::Authorize);
        assert_ne!(
            scripted.decide(&s).unwrap().goal,
            Goal::Authorize,
            "not on offer (on the crew already, or no cupboard known)"
        );
        // A give is an external mind's: the scripted policy never hands
        // its pack away on its own.
        s.offer(Goal::Give(name("Wood")));
        assert!(!matches!(scripted.decide(&s).unwrap().goal, Goal::Give(_)));
    }

    #[test]
    fn reasons_are_bounded_printable_single_lines() {
        let r = Reason::from_text("  two\nlines\tand \u{1b}[31m escapes  ");
        assert_eq!(r.as_str(), "two lines and [31m escapes");
        let long = "x".repeat(REASON_BYTES * 3);
        assert_eq!(Reason::from_text(&long).as_str().len(), REASON_BYTES);
    }

    #[test]
    fn the_summary_json_carries_no_seed_position_or_identity() {
        let mut s = Summary::EMPTY;
        s.items[0] = (name("Wood"), 40);
        s.items_len = 1;
        s.trees.add(12.4, 7);
        let v = s.to_json();
        let text = v.to_string();
        for banned in ["seed", "\"x\"", "\"z\"", "qx", "player_id", "position"] {
            assert!(!text.contains(banned), "{banned} in {text}");
        }
        assert_eq!(v["in_view"]["trees"]["bearing"], "ahead-left");
        assert_eq!(v["pack"]["items"][0]["name"], "Wood");
    }

    /// Whoever is on a society's team and none of its own gives it no orders,
    /// nor its doors a code, a run on or not; its own and its commander do.
    #[test]
    fn a_guest_on_the_team_gives_no_orders() {
        let boss = protocol::Address([0x33; protocol::ADDRESS_BYTES]);
        for (outsider, commander, taken) in [
            (false, None, true),
            (true, None, false),
            (true, Some(boss), true),
        ] {
            let mut s = Summary::EMPTY;
            s.team.mates = 1;
            let line = |text| HeardLine {
                address: boss,
                outsider,
                ..heard(protocol::Channel::Team, text, false)
            };
            s.heard.push(line("follow me"));
            s.heard.push(line("the code is 1234"));
            let mut mind = Scripted::default().with_commander(commander);
            mind.hear(&s);
            assert_eq!(mind.standing.is_some(), taken);
            assert_eq!(mind.code.is_some(), taken);
        }
    }

    /// Heard lines reach an external source labelled the way a player's
    /// chat log labels them, the ring keeps the newest, and none of it is
    /// in the observation.
    #[test]
    fn heard_lines_are_labelled_capped_and_kept_out_of_the_observation() {
        let line = |from: u32, text: &str| HeardLine {
            from,
            text: protocol::ChatText::sanitize(text.as_bytes()).unwrap(),
            ..HeardLine::EMPTY
        };
        let mut s = Summary::EMPTY;
        s.heard.push(HeardLine {
            name: protocol::Name::new("Ash").unwrap(),
            ..line(257, "hi bot")
        });
        s.heard.push(HeardLine {
            agent: true,
            channel: protocol::Channel::Global,
            ..line(258, "raid north")
        });
        let v = s.heard_json();
        assert_eq!(v[0]["from"], "Ash");
        assert_eq!(v[0]["channel"], "local");
        assert_eq!(v[0]["text"], "hi bot");
        assert_eq!(
            (v[1]["from"].as_str(), v[1]["agent"].as_bool()),
            (Some("#258"), Some(true))
        );
        assert_eq!(v[1]["channel"], "global");
        assert!(
            !s.to_json().to_string().contains("hi bot"),
            "the observation"
        );
        for i in 0..SUMMARY_HEARD as u32 {
            s.heard.push(line(300 + i, "x"));
        }
        assert_eq!(s.heard.lines().len(), SUMMARY_HEARD);
        assert_eq!(s.heard.lines()[0].from, 300, "the oldest went first");
    }

    #[test]
    fn the_spend_guard_pauses_at_either_ceiling_and_reopens_with_the_window() {
        let t0 = Instant::now();
        let mut g = SpendGuard::new(3, 5);
        for i in 0..3 {
            assert!(g.allow(t0 + Duration::from_secs(i)));
            g.record(t0 + Duration::from_secs(i));
        }
        assert!(!g.allow(t0 + Duration::from_secs(10)), "hour ceiling");
        let later = t0 + Duration::from_secs(3600);
        assert!(g.allow(later), "a new hour window");
        g.record(later);
        g.record(later);
        assert!(!g.allow(later + Duration::from_secs(3600)), "day ceiling");
        assert!(g.allow(t0 + Duration::from_secs(86400)));
        assert_eq!(g.counts().1, 3);
    }

    struct Counting(u32);
    impl DecisionSource for Counting {
        fn kind(&self) -> SourceKind {
            SourceKind::External
        }
        fn decide(&mut self, s: &Summary) -> Result<Choice, String> {
            self.0 += 1;
            Ok(Choice {
                goal: s.options()[0],
                confidence: 0.5,
                reason: Reason::EMPTY,
                input_tokens: 10,
                output_tokens: 1,
                say: Say::Quiet,
                code: None,
            })
        }
    }

    /// The free scripted policy is never paused by the spend cap; a source
    /// that costs money still is.
    #[test]
    fn the_scripted_policy_is_never_held_by_the_spend_cap() {
        let cfg = MindConfig {
            per_hour: 1,
            per_day: 1,
            ..MindConfig::default()
        };
        let mut mind = Mind::inline(Scripted::default(), cfg).unwrap();
        let mut s = Summary::EMPTY;
        s.offer(Goal::Explore);
        let t0 = Instant::now();
        for i in 0..10 {
            let t = t0 + cfg.interval * i;
            assert!(mind.ask(t, &s), "request {i}");
            assert!(mind.poll(t).is_some());
            assert_ne!(mind.mode(t), Mode::Paused);
        }
        let counts = mind.guard().counts();
        assert_eq!((counts.0, counts.2), (0, 0), "nothing counted against it");
        let mut paid = Mind::inline(Counting(0), cfg).unwrap();
        let t1 = Instant::now();
        assert!(paid.ask(t1, &s));
        assert!(paid.poll(t1).is_some());
        assert!(
            !paid.ask(t1 + cfg.interval, &s),
            "a paid source still stops"
        );
    }

    #[test]
    fn requests_never_exceed_the_floor_and_the_cap_pauses_visibly() {
        let cfg = MindConfig {
            per_hour: 2,
            ..MindConfig::default()
        };
        let mut mind = Mind::inline(Counting(0), cfg).unwrap();
        let mut s = Summary::EMPTY;
        s.offer(Goal::Explore);
        let t0 = Instant::now();
        assert!(mind.ask(t0, &s));
        assert!(!mind.ask(t0, &s), "one outstanding");
        assert_eq!(mind.poll(t0).unwrap().goal, Goal::Explore);
        assert!(
            !mind.ask(t0 + cfg.interval / 2, &s),
            "the once-per-second floor"
        );
        assert!(mind.ask(t0 + cfg.interval, &s));
        assert!(mind.poll(t0 + cfg.interval).is_some());
        assert!(!mind.ask(t0 + cfg.interval * 3, &s), "hour ceiling");
        assert_eq!(mind.mode(t0 + cfg.interval * 3), Mode::Paused);
        assert_eq!((mind.stats.requests, mind.stats.pauses), (2, 1));
        assert_eq!(mind.stats.input_tokens, 20);
        let next_hour = t0 + Duration::from_secs(3601);
        assert!(mind.ask(next_hour, &s));
        assert_eq!(mind.mode(next_hour), Mode::Asking);
    }

    #[test]
    fn late_answers_are_failures_and_back_off() {
        let cfg = MindConfig::default();
        let mut mind = Mind::inline(Counting(0), cfg).unwrap();
        let mut s = Summary::EMPTY;
        s.offer(Goal::Wait);
        let t0 = Instant::now();
        assert!(mind.ask(t0, &s));
        assert!(mind.poll(t0 + cfg.timeout).is_none(), "expired answer");
        assert_eq!((mind.stats.failures, mind.stats.late), (1, 1));
        // The goal it carried is kept for the body to tell the mind, once.
        assert_eq!(mind.take_late(), Some(Goal::Wait));
        assert_eq!(mind.take_late(), None);
        let backoff = t0 + cfg.timeout;
        assert_eq!(mind.mode(backoff), Mode::BackingOff);
        assert!(!mind.ask(backoff + cfg.interval, &s));
        assert!(mind.ask(backoff + cfg.interval * 2, &s));
        // A fresh answer is no late one.
        assert!(mind.poll(backoff + cfg.interval * 2).is_some());
        assert_eq!(mind.take_late(), None);
        // Nor is a turn the autopilot played without asking it: that one
        // was never the mind's, late or not.
        let gate = Some(crate::autopilot::FRIEND_AWAY);
        let mut gated =
            Mind::inline(crate::autopilot::Autopilot::new(Counting(0), gate), cfg).unwrap();
        s.friend = FriendSense {
            set: true,
            ..FriendSense::NONE
        };
        let t1 = Instant::now();
        assert!(gated.ask(t1, &s));
        assert!(gated.poll(t1 + cfg.timeout).is_none(), "expired answer");
        assert_eq!(gated.stats.late, 1);
        assert_eq!(gated.take_late(), None);
    }

    /// The mind reads what ran, why it ended and who chose it, and what
    /// became of its last answer: a choice that never ran is said so, not
    /// left looking like the one that did (#548, #599).
    #[test]
    fn the_mind_reads_its_recent_goals_and_its_answer_s_fate() {
        let mut s = Summary::EMPTY;
        assert_eq!(s.to_json()["recent_goals"], json!([]));
        assert!(s.to_json()["your_last_answer"].is_null());
        let wood = Name::new(b"Wood").unwrap();
        let rows = [
            (Goal::Explore, Outcome::Done, By::Autopilot),
            (Goal::Sell(wood), Outcome::Failed(Why::NotFound), By::Mind),
            (Goal::GoHome, Outcome::Interrupted(Why::LogOff), By::Body),
        ];
        for (goal, outcome, by) in rows {
            s.recent.push(Report {
                goal,
                outcome,
                gained: 3,
                secs: 20,
                by,
            });
        }
        s.answer = Some(AnswerFate::new(Goal::Explore, Fate::DroppedStale));
        let v = s.to_json();
        let recent = v["recent_goals"].as_array().unwrap();
        assert_eq!(recent.len(), 3);
        assert_eq!(recent[0]["goal"], "explore", "oldest first");
        assert_eq!(recent[0]["by"], "autopilot");
        assert!(recent[0]["why"].is_null());
        assert_eq!(recent[1]["outcome"], "failed");
        assert_eq!(recent[1]["why"], Why::NotFound.text());
        assert_eq!(recent[1]["by"], "you");
        assert_eq!(recent[2]["by"], "body");
        assert_eq!(
            v["your_last_answer"],
            json!({"goal": "explore", "fate": Fate::DroppedStale.words(), "why": null})
        );
        // Eight is all it keeps, and the oldest goes first.
        for _ in 0..GOAL_HISTORY {
            s.recent.push(Report {
                goal: Goal::Wait,
                outcome: Outcome::Done,
                gained: 0,
                secs: 1,
                by: By::Mind,
            });
        }
        let recent = s.to_json()["recent_goals"].as_array().unwrap().clone();
        assert_eq!(recent.len(), GOAL_HISTORY);
        assert!(recent.iter().all(|r| r["goal"] == "wait"));
    }

    /// A character's traits move the playbook's numbers, and a body of
    /// middling traits plays it as written.
    #[test]
    fn a_character_s_knobs_change_when_the_playbook_runs() {
        use crate::character::Traits;
        let mut s = Summary::EMPTY;
        for g in Goal::FIXED {
            s.offer(g);
        }
        (s.hp, s.hp_max, s.hits) = (25, 100, 1);
        s.players.add(10.0, 0);
        let pick = |knobs| Scripted::with_knobs(knobs).pick(&s).0;
        assert_eq!(pick(Traits::MID.knobs()), Goal::Flee);
        assert_eq!(pick(Traits::MID.knobs()), Scripted::default().pick(&s).0);
        assert_ne!(pick(Traits([100; 7]).knobs()), Goal::Flee, "the bold stay");
    }

    /// The playbook gets a downed teammate up while it holds a syringe: a
    /// revive on offer comes before the work, after a badly hurt body's
    /// own retreat; the one on offer is the one picked.
    #[test]
    fn the_scripted_policy_revives_a_downed_teammate() {
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        s.offer(Goal::Explore);
        s.offer(Goal::GatherWood);
        s.trees.add(10.0, 0);
        (s.food_max, s.water_max, s.food, s.water) = (100, 100, 100, 100);
        (s.hp_max, s.hp) = (100, 100);
        s.free_slots = 20;
        s.team.who_len = 2;
        assert_eq!(scripted.pick(&s).0, Goal::GatherWood, "nobody down");
        s.offer(Goal::ReviveMate(2));
        let (goal, why) = scripted.pick(&s);
        assert_eq!(goal, Goal::ReviveMate(2), "{why}");
        // Badly hurt with a body in view and struck: away first.
        s.hits = 1;
        s.hp = 5;
        s.players.add(5.0, 0);
        s.offer(Goal::Flee);
        assert_eq!(scripted.pick(&s).0, Goal::Flee);
    }

    #[test]
    fn the_scripted_policy_only_picks_offered_goals() {
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        s.offer(Goal::Explore);
        s.offer(Goal::GatherWood);
        s.food_max = 100;
        s.water_max = 100;
        s.food = 100;
        s.water = 100;
        s.free_slots = 20;
        assert_eq!(scripted.pick(&s).0, Goal::Explore, "no tree in view");
        s.trees.add(10.0, 0);
        assert_eq!(scripted.pick(&s).0, Goal::GatherWood);
        // A pack nearly full keeps its last slots for what it makes.
        s.free_slots = SCRIPTED_STASH_FREE_SLOTS;
        assert_eq!(scripted.pick(&s).0, Goal::Explore, "no room to spare");
        s.free_slots = 20;
        s.water = 10;
        assert_eq!(scripted.pick(&s).0, Goal::GatherWood, "drink not offered");
        s.offer(Goal::Drink);
        assert_eq!(scripted.pick(&s).0, Goal::Drink);
        s.water = 100;
        let hatchet = name("Stone Hatchet");
        s.craftable[0] = hatchet;
        s.craftable_len = 1;
        s.offer(Goal::Craft(hatchet));
        assert_eq!(scripted.pick(&s).0, Goal::Craft(hatchet));
        s.items[0] = (hatchet, 1);
        s.items_len = 1;
        assert_ne!(scripted.pick(&s).0, Goal::Craft(hatchet), "already owned");
        // A heartbeat keeps a working goal, unless something is urgent.
        s.current = Some(Report {
            goal: Goal::GatherWood,
            outcome: Outcome::Running,
            gained: 150,
            secs: 30,
            by: By::Mind,
        });
        s.trigger = Trigger::Heartbeat;
        assert_eq!(scripted.pick(&s).0, Goal::GatherWood);
        s.water = 10;
        assert_eq!(scripted.pick(&s).0, Goal::Drink, "thirst outranks the work");
    }

    /// A transcript cut into pieces comes back as one line, marked voice,
    /// and a typed line after it stays its own.
    #[test]
    fn a_spoken_line_is_one_line_again() {
        let mut s = Summary::EMPTY;
        let said = "doc follow me to the big rock by the river and bring the bat";
        for (text, more) in crate::agent_voice::pieces(said) {
            s.heard.push(HeardLine {
                from: 9,
                text,
                voice: true,
                more,
                ..HeardLine::EMPTY
            });
        }
        s.heard.push(heard(protocol::Channel::Local, "hi", false));
        let v = s.heard_json();
        assert_eq!(v.as_array().unwrap().len(), 2);
        assert_eq!(v[0]["text"], said);
        assert_eq!(v[0]["voice"], true);
        assert!(v[1].get("voice").is_none());
    }

    fn heard(channel: protocol::Channel, text: &str, agent: bool) -> HeardLine {
        HeardLine {
            from: 7,
            agent,
            channel,
            text: protocol::ChatText::sanitize(text.as_bytes()).unwrap(),
            ..HeardLine::EMPTY
        }
    }

    fn said(choice: &Choice) -> Option<String> {
        match choice.say {
            Say::Team(lines) => Some(String::from_utf8_lossy(lines.first.as_bytes()).into_owned()),
            _ => None,
        }
    }

    /// A crew follower (`--minds N`) takes its leader's team-chat lines as
    /// orders though the leader is an agent; any other agent's are not.
    #[test]
    fn a_follower_takes_its_crew_leaders_orders() {
        let lead = protocol::Address([0x11; protocol::ADDRESS_BYTES]);
        let other = protocol::Address([0x22; protocol::ADDRESS_BYTES]);
        let mut scripted = Scripted::default().with_leader(Some(lead));
        let mut s = Summary::EMPTY;
        for g in [Goal::Explore, Goal::Wait, Goal::Follow] {
            s.offer(g);
        }
        (s.food_max, s.water_max, s.food, s.water) = (100, 100, 100, 100);
        s.free_slots = 20;
        s.team.mates = 1;
        s.team.awake.add(6.0, 0);
        let from = |address, text: &str| HeardLine {
            address,
            ..heard(protocol::Channel::Team, text, true)
        };
        s.heard.push(from(other, "follow me"));
        assert_eq!(
            scripted.decide(&s).unwrap().goal,
            Goal::Explore,
            "not its leader"
        );
        s.heard.clear();
        s.heard.push(from(lead, "stay here"));
        assert_eq!(scripted.decide(&s).unwrap().goal, Goal::Wait, "its leader");
    }

    /// With a commander (`--commander`) only its lines are orders, an
    /// agent's too; a line opening with a job or a teammate's name is for
    /// them only; patrol stands and defend is once.
    #[test]
    fn a_crew_obeys_its_commander_by_job_and_by_name() {
        let boss = protocol::Address([0x33; protocol::ADDRESS_BYTES]);
        let mate = protocol::Address([0x44; protocol::ADDRESS_BYTES]);
        let mut scripted = Scripted::default().with_commander(Some(boss));
        let mut s = Summary::EMPTY;
        for g in [Goal::Explore, Goal::Wait, Goal::Follow, Goal::Patrol] {
            s.offer(g);
        }
        (s.food_max, s.water_max, s.food, s.water) = (100, 100, 100, 100);
        s.free_slots = 20;
        s.team.mates = 1;
        s.team.awake.add(6.0, 0);
        s.team.who[0] = Who {
            id: 8,
            name: protocol::Name::new("Miller-3").unwrap(),
            address: mate,
        };
        s.team.who_len = 1;
        s.society.set = true;
        s.society.role = Role::Farmer;
        let mut ask = |s: &mut Summary, address, agent, text: &str| {
            s.heard.clear();
            s.heard.push(HeardLine {
                address,
                ..heard(protocol::Channel::Team, text, agent)
            });
            scripted.decide(s).unwrap()
        };
        assert_eq!(
            ask(&mut s, mate, false, "stay").goal,
            Goal::Explore,
            "not the commander"
        );
        let c = ask(&mut s, boss, true, "farmers patrol");
        assert_eq!(
            (c.goal, said(&c).as_deref()),
            (Goal::Patrol, Some("on patrol"))
        );
        assert_eq!(
            ask(&mut s, boss, false, "guards stay").goal,
            Goal::Patrol,
            "not its job"
        );
        assert_eq!(
            ask(&mut s, boss, false, "Miller-3 stay").goal,
            Goal::Patrol,
            "a teammate's"
        );
        assert_eq!(ask(&mut s, boss, false, "all: stay").goal, Goal::Wait);
        // Defend is a run, once: home not struck, it says so.
        let c = ask(&mut s, boss, false, "defend");
        assert_eq!(said(&c).as_deref(), Some("can't right now"));
        // Its own name opening the line says who it is for: no stone run.
        s.team.name = protocol::Name::new("Stone-2").unwrap();
        let c = ask(&mut s, boss, false, "Stone-2 follow me");
        assert_eq!(
            (c.goal, said(&c).as_deref()),
            (Goal::Follow, Some("following you"))
        );
    }

    /// A turncoat gone stray waits to be taken on, gets on its new team's
    /// cupboard once it has their code, and lapsed walks to THE GATE.
    #[test]
    fn a_stray_waits_to_be_taken_on_then_works_for_its_new_team() {
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        for g in [Goal::Explore, Goal::Wait, Goal::Meet, Goal::Authorize] {
            s.offer(g);
        }
        (s.food_max, s.water_max, s.food, s.water) = (100, 100, 100, 100);
        s.free_slots = 20;
        s.turn = Turn::Stray;
        assert_eq!(scripted.pick(&s).0, Goal::Wait, "a free hand waits");
        s.water = 5;
        assert_ne!(scripted.pick(&s).0, Goal::Wait, "not thirsty");
        s.water = 100;
        s.turn = Turn::Taken;
        s.team.mates = 1;
        s.team.awake.add(6.0, 0);
        assert_ne!(scripted.pick(&s).0, Goal::Authorize, "no code yet");
        s.team.code = true;
        assert_eq!(
            scripted.pick(&s).0,
            Goal::Authorize,
            "onto the new cupboard"
        );
        s.team = Summary::EMPTY.team;
        s.turn = Turn::Lapsed;
        assert_eq!(scripted.pick(&s).0, Goal::Meet, "to THE GATE, alone");
        s.turn = Turn::Loyal;
        assert_ne!(scripted.pick(&s).0, Goal::Meet);
    }

    /// A teammate's words on team chat are orders: follow and stay stand
    /// until the next order, a run happens once, help is answered, and a
    /// number is the team's code. An agent's line and a local line are not.
    #[test]
    fn the_scripted_policy_takes_its_teams_orders() {
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        for g in [Goal::Explore, Goal::Wait, Goal::Follow, Goal::SupplyWood] {
            s.offer(g);
        }
        (s.food_max, s.water_max, s.food, s.water) = (100, 100, 100, 100);
        s.free_slots = 20;
        s.team.mates = 1;
        s.team.awake.add(6.0, 0);
        let mut ask = |s: &mut Summary, line: Option<HeardLine>| {
            s.heard.clear();
            if let Some(line) = line {
                s.heard.push(line);
            }
            scripted.decide(s).unwrap()
        };
        use protocol::Channel::{Local, Team};
        assert_eq!(
            ask(&mut s, None).goal,
            Goal::Explore,
            "near its teammate, it works"
        );

        let c = ask(&mut s, Some(heard(Team, "follow me", false)));
        assert_eq!(
            (c.goal, said(&c).as_deref()),
            (Goal::Follow, Some("following you"))
        );
        assert_eq!(ask(&mut s, None).goal, Goal::Follow, "a follow stands");
        assert_eq!(
            ask(&mut s, Some(heard(Team, "follow me", true))).goal,
            Goal::Follow
        );
        assert!(
            said(&ask(&mut s, Some(heard(Local, "stay", false)))).is_none(),
            "local is no order"
        );

        let c = ask(&mut s, Some(heard(Team, "stay here", false)));
        assert_eq!(
            (c.goal, said(&c).as_deref()),
            (Goal::Wait, Some("holding here"))
        );
        assert_eq!(
            ask(&mut s, Some(heard(Team, "stay", true))).goal,
            Goal::Wait
        );

        let c = ask(&mut s, Some(heard(Team, "go get wood", false)));
        assert_eq!(
            (c.goal, said(&c).as_deref()),
            (Goal::SupplyWood, Some("on it: wood"))
        );
        assert_eq!(
            ask(&mut s, None).goal,
            Goal::Explore,
            "a run is once, and ends the hold"
        );

        let c = ask(&mut s, Some(heard(Team, "get stone", false)));
        assert_eq!(
            said(&c).as_deref(),
            Some("show me your box first"),
            "not offered"
        );

        let c = ask(&mut s, Some(heard(Team, "help", false)));
        assert_eq!(said(&c).as_deref(), Some(orders::HELP));

        let c = ask(&mut s, Some(heard(Team, "code is 1234", false)));
        assert_eq!(c.code.map(crate::agent::lock::LockCode::wire), Some(1234));
        assert_eq!(said(&c).as_deref(), Some("got the code"));
        assert!(
            ask(&mut s, Some(heard(Team, "9999", true))).code.is_none(),
            "an agent's number"
        );

        // Off the team, an order is forgotten.
        ask(&mut s, Some(heard(Team, "follow", false)));
        s.team.mates = 0;
        assert_eq!(ask(&mut s, None).goal, Goal::Explore);
    }

    /// The base short of what a stall sells, and no junk: a load of wood
    /// goes to SALVAGE for it. With the junk, the stall; hungry, food before
    /// either; fed and nothing sold there wanted, neither.
    #[test]
    fn wood_and_stone_are_sold_for_what_the_base_is_short_of() {
        let named = |n: &[u8]| Name::new(n).unwrap();
        let (sell, buy) = (Goal::Sell(named(b"Wood")), Goal::Buy(named(b"Gears")));
        let mut s = Summary::EMPTY;
        (s.food_max, s.water_max, s.food, s.water) = (100, 100, 100, 100);
        (s.hp, s.hp_max, s.free_slots) = (100, 100, 20);
        s.gate = Some(Place::at(200.0, 0));
        s.needs[0] = (named(b"Gears"), 3);
        s.needs_len = 1;
        s.offer(Goal::GatherWood);
        s.trees.add(20.0, 0);
        assert_eq!(raise_junk(&s).map(|p| p.0), Some(Goal::GatherWood));
        s.items[0] = (named(b"Wood"), SELL_LOAD);
        s.items_len = 1;
        s.offer(sell);
        assert_eq!(raise_junk(&s).map(|p| p.0), Some(sell));
        s.offer(buy);
        assert_eq!(errand(&s).map(|p| p.0), Some(buy));
        s.water = ERRAND_METER_PCT as u16 - 1;
        assert_ne!(errand(&s).map(|p| p.0), Some(buy), "thirsty");
        assert_ne!(raise_junk(&s).map(|p| p.0), Some(sell));
        s.water = 100;
        s.needs[0].0 = named(b"Stone");
        assert_eq!(raise_junk(&s), None);

        // Under a quarter of a meter, food comes before all of it.
        let mut scripted = Scripted::default();
        s.needs[0].0 = named(b"Gears");
        s.offer(Goal::Forage);
        s.bushes.add(10.0, 0);
        s.food = HUNGRY_PCT as u16 - 1;
        assert_eq!(scripted.pick(&s).0, Goal::Forage);
    }

    /// A society (`agent::society`): its founder waits at THE GATE for
    /// the crew and invites each crewmate who walks up; a crewmate goes
    /// there until it is on its founder's team. Living in the base, a
    /// farmer runs for what the boxes hold least of against its aim, a
    /// guard walks its ring, a farmer leaves a teammate's fight to the
    /// guards, and a founder never trails its crew about.
    /// Boxes that hold all they take of wood and stone send nobody for more:
    /// farmers aimed for more than a base keeps, and 576 loads in two days
    /// were turned back at the box.
    #[test]
    fn boxes_at_their_cap_are_not_short_of_anything() {
        use crate::agent::stash::stock_cap;
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content");
        let content = content::Content::load_dir(&dir).expect("shipped content loads");
        let mut s = Summary::EMPTY;
        (s.food_max, s.water_max, s.food, s.water) = (100, 100, 100, 100);
        s.free_slots = 20;
        s.society = SocietySense {
            set: true,
            role: Role::Farmer,
            crew: 3,
            founded: true,
            ..SocietySense::NONE
        };
        s.team.mates = 3;
        s.team.home.add(12.0, 0);
        for (i, (name, aim)) in FARM_AIMS.into_iter().enumerate() {
            let item = content.items.iter().find(|r| r.name == name).unwrap();
            let cap = stock_cap(item.stack as u16);
            // Room past the aim for half a stack of a run's load.
            assert!(aim + item.stack / 2 <= cap, "{name}");
            s.home_holds[i] = (Name::new(name.as_bytes()).unwrap(), cap);
        }
        s.home_holds_len = FARM_AIMS.len() as u8;
        s.trees.add(20.0, 0);
        s.stone_nodes.add(20.0, 0);
        for g in [Goal::Explore, Goal::SupplyWood, Goal::SupplyStone] {
            s.offer(g);
        }
        let pick = |s: &Summary| society_work(s).map(|p| p.0);
        assert_eq!(pick(&s), None);
        s.home_holds[1].1 = 3000;
        assert_eq!(pick(&s), Some(Goal::SupplyStone));
        // Nor does a runner walk its load home for them.
        s.society.role = Role::Runner;
        s.items[0] = (Name::new(b"Stone").unwrap(), RUNNER_SELL_AT);
        s.items_len = 1;
        s.offer(Goal::Deliver);
        assert_eq!(pick(&s), Some(Goal::Deliver));
        s.home_holds[1].1 = 4000;
        assert_ne!(pick(&s), Some(Goal::Deliver));
    }

    #[test]
    fn a_society_comes_together_and_goes_to_work() {
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        s.offer(Goal::Explore);
        (s.food_max, s.water_max, s.food, s.water) = (100, 100, 100, 100);
        s.free_slots = 20;
        let pick = |scripted: &mut Scripted, s: &Summary| scripted.decide(s).unwrap().goal;
        s.society = SocietySense {
            set: true,
            role: Role::Founder,
            crew: 3,
            crew_missing: 2,
            ..SocietySense::NONE
        };
        assert_eq!(pick(&mut scripted, &s), Goal::Explore, "no gate to meet at");
        s.offer(Goal::Meet);
        assert_eq!(pick(&mut scripted, &s), Goal::Meet);
        s.society.crew_reachable = true;
        s.offer(Goal::Invite);
        assert_eq!(pick(&mut scripted, &s), Goal::Invite);

        // A crewmate, off its founder's team: to THE GATE.
        s.society.role = Role::Farmer;
        s.society.crew_reachable = false;
        assert_eq!(pick(&mut scripted, &s), Goal::Meet);
        // Hungry it walks on, past bushes; starving it stops to look for
        // food, unless one of its crew is right there.
        s.food = 15;
        assert_eq!(pick(&mut scripted, &s), Goal::Meet);
        s.food = 2;
        s.offer(Goal::Forage);
        assert_eq!(pick(&mut scripted, &s), Goal::Forage);
        s.society.crew_near.add(10.0, 0);
        assert_eq!(pick(&mut scripted, &s), Goal::Meet);
        s.society.crew_near = Sighting::NONE;
        s.food = 100;
        s.society.founded = true;
        assert_eq!(pick(&mut scripted, &s), Goal::Explore, "on the team");

        // Home: the boxes hold plenty of wood and little stone.
        s.team.mates = 3;
        s.team.home.add(12.0, 0);
        s.home_holds[0] = (Name::new(b"Wood").unwrap(), 3400);
        s.home_holds[1] = (Name::new(b"Stone").unwrap(), 100);
        s.home_holds_len = 2;
        for g in [
            Goal::SupplyWood,
            Goal::SupplyStone,
            Goal::Follow,
            Goal::Patrol,
        ] {
            s.offer(g);
        }
        assert_eq!(pick(&mut scripted, &s), Goal::SupplyStone);
        // No stone in sight a moment ago: wood instead, for now.
        s.last = Some(Report {
            goal: Goal::SupplyStone,
            outcome: Outcome::Failed(Why::NotFound),
            gained: 0,
            secs: 20,
            by: By::Mind,
        });
        assert_eq!(pick(&mut scripted, &s), Goal::SupplyWood);
        s.last = None;
        // Ore is shortest of all, but none is in view or remembered while
        // trees are: wood, not a search for ore, and the two runs it knows
        // nothing of are not taken turn about while it does (#362).
        s.offer(Goal::SupplyOre);
        s.trees.add(20.0, 0);
        assert_eq!(pick(&mut scripted, &s), Goal::SupplyWood);
        s.ore_nodes.add(30.0, 2);
        assert_eq!(pick(&mut scripted, &s), Goal::SupplyOre, "ore in view");
        s.ore_nodes = Sighting::default();
        s.trees = Sighting::default();
        assert_eq!(
            pick(&mut scripted, &s),
            Goal::SupplyOre,
            "nothing known: the shortest"
        );
        s.options_len -= 1;
        // Carrying plenty, with its founder near: into the founder's hands.
        s.offer(Goal::HandOver);
        assert_eq!(pick(&mut scripted, &s), Goal::HandOver);
        s.options_len -= 1;
        s.team.mate_attacked = true;
        assert_eq!(
            pick(&mut scripted, &s),
            Goal::SupplyStone,
            "a farmer's fight is the guards'"
        );
        s.society.role = Role::Guard;
        assert_eq!(pick(&mut scripted, &s), Goal::Follow, "a guard runs to it");
        s.team.mate_attacked = false;
        assert_eq!(pick(&mut scripted, &s), Goal::Patrol);
        // What a guard walked in with goes in the boxes first, while they
        // have room; and a runner's load is no surplus while they are short
        // of it.
        s.offer(Goal::Deliver);
        assert_eq!(pick(&mut scripted, &s), Goal::Patrol, "nothing to stow");
        // Starving with its crew formed, it goes home to the food there, and
        // its mind keeps its turns.
        (s.food, s.team.home_has_needs) = (2, true);
        assert_eq!(pick(&mut scripted, &s), Goal::Deliver);
        assert!(!crew_forming(&s));
        (s.food, s.team.home_has_needs) = (100, false);
        s.items[0] = (Name::new(b"Stone").unwrap(), RUNNER_SELL_AT);
        s.items_len = 1;
        assert_eq!(pick(&mut scripted, &s), Goal::Deliver);
        s.team.home_full = true;
        assert_eq!(pick(&mut scripted, &s), Goal::Patrol);
        s.team.home_full = false;
        s.society.role = Role::Runner;
        s.offer(Goal::Sell(Name::new(b"Stone").unwrap()));
        assert_eq!(pick(&mut scripted, &s), Goal::Deliver);
        // A work open that takes stone changes nothing of that; once the
        // boxes have theirs, the load is the work's before the stall's.
        let need = |s: &mut Summary, what: &[u8]| {
            s.works[0] = WorkSense {
                state: sim_core::works::WORK_OPEN,
                needs_len: 1,
                ..WorkSense::EMPTY
            };
            s.works[0].needs[0] = (Name::new(what).unwrap(), 2000);
            s.works_len = 1;
        };
        need(&mut s, b"Stone");
        s.offer(Goal::FeedWork);
        assert_eq!(pick(&mut scripted, &s), Goal::Deliver, "the boxes first");
        s.home_holds[1].1 = 3500;
        assert_eq!(pick(&mut scripted, &s), Goal::FeedWork);
        // A work that takes junk is not given the few a runner is saving.
        need(&mut s, b"Junk");
        s.items[1] = (Name::new(b"Junk").unwrap(), RUNNER_BANK_AT - 1);
        s.items_len = 2;
        let sells = Goal::Sell(Name::new(b"Stone").unwrap());
        assert_eq!(pick(&mut scripted, &s), sells, "its savings are its own");
        s.items[1].1 = RUNNER_BANK_AT;
        assert_eq!(pick(&mut scripted, &s), Goal::Deliver, "the takings home");
        s.withdraw(Goal::FeedWork);
        (s.items_len, s.works_len) = (1, 0);
        assert_eq!(pick(&mut scripted, &s), sells);
        (s.items_len, s.options_len) = (0, s.options_len - 2);

        // A founder leads: a teammate far off is not followed.
        s.society.role = Role::Founder;
        s.team.awake.add(200.0, 0);
        assert_ne!(pick(&mut scripted, &s), Goal::Follow);
        let j = s.to_json();
        assert_eq!(j["society"]["my_role"], "founder");
        s.society = SocietySense::NONE;
        assert!(
            s.to_json().get("society").is_none(),
            "a lone body is sent nothing"
        );
    }

    /// Its friend (`--friend`): met at THE GATE while online and not on its
    /// team, invited first once in reach, and named in what an external
    /// source is sent — their lines marked as theirs.
    #[test]
    fn the_scripted_policy_meets_and_invites_its_friend() {
        let friend =
            protocol::Address::from_hex(b"0x00000000000000000000000000000000000000f1").unwrap();
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        s.offer(Goal::Explore);
        (s.food_max, s.water_max, s.food, s.water) = (100, 100, 100, 100);
        s.free_slots = 20;
        assert_eq!(s.friend_json(), Value::Null, "no friend named");
        s.friend = FriendSense {
            set: true,
            who: Who {
                id: 7,
                name: protocol::Name::new("Ash").unwrap(),
                address: friend,
            },
            ..FriendSense::NONE
        };
        assert_eq!(scripted.decide(&s).unwrap().goal, Goal::Explore, "away");
        s.friend.online = true;
        s.offer(Goal::Meet);
        assert_eq!(scripted.decide(&s).unwrap().goal, Goal::Meet);
        s.friend.reachable = true;
        s.offer(Goal::Invite);
        let c = scripted.decide(&s).unwrap();
        assert_eq!(
            (c.goal, said(&c).as_deref()),
            (Goal::Invite, Some("invite sent: press Y"))
        );
        s.friend.on_team = true;
        assert_eq!(scripted.decide(&s).unwrap().goal, Goal::Explore, "teamed");
        let j = s.friend_json();
        assert_eq!(j["name"], "Ash");
        assert_eq!(j["wallet"], "0x00000000000000000000000000000000000000f1");
        assert_eq!(
            (j["online"].clone(), j["on_my_team"].clone()),
            (json!(true), json!(true))
        );
        s.heard.push(HeardLine {
            from: 7,
            name: protocol::Name::new("Ash").unwrap(),
            address: friend,
            text: protocol::ChatText::sanitize(b"hey doc").unwrap(),
            ..HeardLine::EMPTY
        });
        s.heard.push(heard(protocol::Channel::Local, "hi", false));
        let lines = s.heard_json();
        assert_eq!(
            (lines[0]["friend"].clone(), lines[1]["friend"].clone()),
            (json!(true), json!(false))
        );
    }

    /// A person near it asking to team up in local chat is invited when
    /// someone is in reach; else it says how.
    #[test]
    fn the_scripted_policy_invites_who_asks() {
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        s.offer(Goal::Explore);
        (s.food_max, s.water_max, s.food, s.water) = (100, 100, 100, 100);
        s.free_slots = 20;
        s.heard
            .push(heard(protocol::Channel::Local, "wanna team?", false));
        let c = scripted.decide(&s).unwrap();
        assert_eq!(c.goal, Goal::Explore);
        assert_eq!(said(&c).as_deref(), Some("come closer, or press N on me"));
        s.offer(Goal::Invite);
        let c = scripted.decide(&s).unwrap();
        assert_eq!(
            (c.goal, said(&c).as_deref()),
            (Goal::Invite, Some("invite sent: press Y"))
        );
        s.heard.clear();
        assert_eq!(
            scripted.decide(&s).unwrap().goal,
            Goal::Explore,
            "nobody asked"
        );
        s.heard.push(heard(protocol::Channel::Local, "team?", true));
        assert_eq!(
            scripted.decide(&s).unwrap().goal,
            Goal::Explore,
            "an agent asked"
        );
        // On global chat, where a person's starts, only from beside it.
        for (near, text, goal) in [
            (false, "team?", Goal::Explore),
            (true, "my team got raided", Goal::Explore),
            (true, "team?", Goal::Invite),
        ] {
            s.heard.clear();
            s.heard.push(HeardLine {
                near,
                ..heard(protocol::Channel::Global, text, false)
            });
            assert_eq!(scripted.decide(&s).unwrap().goal, goal, "{near} {text}");
        }
    }

    /// A host sets out for THE GATE on the meters the shipped balance wakes
    /// it with, eating what the way there offers. Nearly out, it goes and
    /// fills up, though its wait is still running, and then comes back.
    #[test]
    fn a_scripted_host_waits_hungry_and_leaves_to_fill_up() {
        let content = content::Content::from_sources(&crate::agent::wiki::SOURCES).unwrap();
        let shipped = &content.balance.survival;
        let traits = crate::character::Traits::MID;
        let mut scripted = Scripted::with_knobs(traits.knobs());
        let mut s = Summary::EMPTY;
        for g in [Goal::Explore, Goal::Forage, Goal::GatherWood, Goal::Meet] {
            s.offer(g);
        }
        s.trees.add(10.0, 0);
        s.free_slots = 20;
        s.hosting = true;
        (s.hp_max, s.hp) = (100, 100);
        (s.food_max, s.food) = (shipped.max_food as u16, shipped.spawn_food as u16);
        (s.water_max, s.water) = (shipped.max_water as u16, shipped.spawn_water as u16);
        assert_eq!(scripted.pick(&s).0, Goal::Meet, "as it woke");
        s.bushes.add(10.0, 0);
        assert_eq!(scripted.pick(&s).0, Goal::Forage, "a bush on the way");
        s.bushes = Sighting::default();
        assert_eq!(scripted.pick(&s).0, Goal::Meet, "and on");
        (s.food_max, s.water_max, s.water) = (100, 100, 100);
        let report = |goal, outcome| Report {
            goal,
            outcome,
            gained: 0,
            secs: 20,
            by: By::Mind,
        };
        s.current = Some(report(Goal::Meet, Outcome::Done));
        for (food, meets) in [
            (SCRIPTED_HOST_OUT_PCT, true),
            (SCRIPTED_HOST_OUT_PCT - 1, false),
            (SCRIPTED_HOST_FED_PCT - 1, false),
            (SCRIPTED_HOST_FED_PCT, true),
            (SCRIPTED_HOST_OUT_PCT, true),
        ] {
            s.food = food as u16;
            let (goal, why) = scripted.pick(&s);
            let want = if meets { Goal::Meet } else { Goal::Forage };
            assert_eq!(goal, want, "food {food}: {why}");
        }
        // Nothing found: farther afield, not back to work.
        s.food = 5;
        s.current = None;
        s.last = Some(report(Goal::Forage, Outcome::Failed(Why::NotFound)));
        assert_eq!(scripted.pick(&s).0, Goal::Explore);
        // Somebody took it on: its meters are the playbook's again.
        s.hosting = false;
        s.food = HUNGRY_PCT as u16;
        assert_eq!(scripted.pick(&s).0, Goal::GatherWood);
    }

    /// Hurt: heal when nobody is about, run only when nearly done, and
    /// otherwise leave the fight to the reflex. With stone tools, arm up
    /// in order, arrows only for a bow owned.
    #[test]
    fn the_scripted_policy_heals_runs_late_and_arms_up() {
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        for g in [Goal::Explore, Goal::Flee, Goal::Heal] {
            s.offer(g);
        }
        (s.hp, s.hp_max) = (50, 100);
        assert_eq!(scripted.pick(&s).0, Goal::Heal);
        s.threats_len = 1;
        s.players.add(4.0, 0);
        s.hits = 1;
        assert_eq!(scripted.pick(&s).0, Goal::Explore, "the reflex fights");
        s.hp = 20;
        assert_eq!(scripted.pick(&s).0, Goal::Flee);
        s = Summary::EMPTY;
        s.offer(Goal::Explore);
        let craft = |s: &mut Summary, n: &str| {
            let n = name(n);
            s.craftable[s.craftable_len as usize] = n;
            s.craftable_len += 1;
            s.offer(Goal::Craft(n));
        };
        for n in ["Wooden Spear", "Hunting Bow", "Wooden Arrow", "Bandage"] {
            craft(&mut s, n);
        }
        assert_eq!(scripted.pick(&s).0, Goal::Explore, "no stone tool yet");
        s.items[0] = (name("Stone Hatchet"), 1);
        s.items_len = 1;
        assert_eq!(scripted.pick(&s).0, Goal::Craft(name("Wooden Spear")));
        s.items[1] = (name("Wooden Spear"), 1);
        s.items_len = 2;
        assert_eq!(scripted.pick(&s).0, Goal::Craft(name("Hunting Bow")));
        // No cloth for the bow: arrows wait for one, bandages do not.
        s.craftable[1] = name("Bandage");
        s.craftable_len = 1;
        s.craftable[0] = name("Wooden Arrow");
        s.craftable_len = 2;
        assert_eq!(scripted.pick(&s).0, Goal::Craft(name("Bandage")));
        s.items[2] = (name("Hunting Bow"), 1);
        s.items_len = 3;
        assert_eq!(scripted.pick(&s).0, Goal::Craft(name("Wooden Arrow")));
    }

    /// #551, #552: living in a base whose boxes are all full, a scripted
    /// body makes a box when it has none, then puts it down; one in the
    /// pack that cannot go down yet is no reason to make another.
    #[test]
    fn a_full_team_base_gets_another_box() {
        let name = |n: &str| Name::new(n.as_bytes()).unwrap();
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        (s.food, s.food_max, s.water, s.water_max) = (100, 100, 100, 100);
        s.free_slots = 20;
        s.bags = 1;
        s.items[0] = (name("Stone Hatchet"), 1);
        s.items[1] = (name("Stone Pickaxe"), 1);
        s.items_len = 2;
        s.team.home.add(5.0, 0);
        s.team.home_boxes = 1;
        s.team.lives_there = true;
        s.team.bag_there = true;
        s.offer(Goal::Explore);
        s.offer(Goal::GatherWood);
        s.trees.add(10.0, 0);
        let small_box = name(crate::agent::build::BOX_ITEM);
        s.craftable[0] = small_box;
        s.craftable_len = 1;
        s.offer(Goal::Craft(small_box));
        assert_ne!(
            scripted.pick(&s).0,
            Goal::Craft(small_box),
            "no box while there is room"
        );
        s.team.home_full = true;
        assert_eq!(scripted.pick(&s).0, Goal::Craft(small_box));
        s.items[2] = (small_box, 1);
        s.items_len = 3;
        assert_ne!(
            scripted.pick(&s).0,
            Goal::Craft(small_box),
            "one in the pack is enough"
        );
        s.offer(Goal::AddBox);
        assert_eq!(scripted.pick(&s).0, Goal::AddBox);
    }

    #[test]
    fn with_stone_tools_the_playbook_makes_a_bag_and_puts_it_down() {
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        (s.food, s.food_max, s.water, s.water_max) = (100, 100, 100, 100);
        s.free_slots = 20;
        s.offer(Goal::Explore);
        s.offer(Goal::GatherHemp);
        s.hemp.add(10.0, 0);
        let bag = name(BAG_ITEM);
        s.craftable[0] = bag;
        s.craftable_len = 1;
        s.offer(Goal::Craft(bag));
        s.items[0] = (name("Stone Hatchet"), 1);
        s.items_len = 1;
        assert_ne!(scripted.pick(&s).0, Goal::Craft(bag), "a pickaxe first");
        s.items[1] = (name("Stone Pickaxe"), 1);
        s.items_len = 2;
        assert_eq!(scripted.pick(&s).0, Goal::Craft(bag));
        s.craftable_len = 0;
        assert_eq!(scripted.pick(&s).0, Goal::GatherHemp, "cloth for one");
        // A full pack is not why it was short of cloth: hemp does not help.
        s.free_slots = 0;
        assert_ne!(scripted.pick(&s).0, Goal::GatherHemp, "no room for one");
        s.free_slots = 20;
        s.items[2] = (bag, 1);
        s.items_len = 3;
        s.offer(Goal::Bag);
        assert_eq!(scripted.pick(&s).0, Goal::Bag);
        s.bags = 1;
        assert_ne!(scripted.pick(&s).0, Goal::Bag, "one is enough for now");
        // The backpack from a death, near and unwatched, comes before work.
        s.offer(Goal::Recover);
        s.current = Some(Report {
            goal: Goal::Forage,
            outcome: Outcome::Running,
            gained: 0,
            secs: 3,
            by: By::Mind,
        });
        assert_eq!(scripted.pick(&s).0, Goal::Recover);
    }

    #[test]
    fn with_a_bag_down_the_playbook_gathers_for_the_base_then_builds_it() {
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        (s.food, s.food_max, s.water, s.water_max) = (100, 100, 100, 100);
        s.free_slots = 20;
        s.items[0] = (name("Stone Hatchet"), 1);
        s.items[1] = (name("Stone Pickaxe"), 1);
        s.items_len = 2;
        s.bags = 1;
        for g in [
            Goal::Explore,
            Goal::GatherWood,
            Goal::GatherStone,
            Goal::Build,
        ] {
            s.offer(g);
        }
        s.trees.add(10.0, 0);
        s.stone_nodes.add(12.0, 2);
        s.needs[0] = (name("Stone"), 900);
        s.needs_len = 1;
        s.milestone = Milestone::Stone;
        assert_eq!(scripted.pick(&s).0, Goal::GatherStone, "the missing stone");
        // None in sight: what the pack pays for goes up meanwhile.
        s.stone_nodes = Sighting::default();
        assert_eq!(scripted.pick(&s).0, Goal::Build);
        s.needs_len = 0;
        assert_eq!(scripted.pick(&s).0, Goal::Build, "all in the pack");
        // Everything made: what the spare pays for (a metal door) goes up
        // while an op is on offer, and nothing more is built when none is.
        s.milestone = Milestone::Done;
        assert_eq!(scripted.pick(&s).0, Goal::Build);
        s.options_len = 3;
        assert!(!s.offers(Goal::Build));
        assert_eq!(scripted.pick(&s).0, Goal::GatherWood);
        assert_eq!(Goal::GoHome.label().as_str(), "go_home");
        assert_eq!(Goal::Stash.label().as_str(), "stash");
        assert!(Goal::FIXED
            .iter()
            .all(|g| g.label().as_str().len() <= LABEL_BYTES));
    }

    #[test]
    fn the_playbook_goes_home_for_the_box_and_the_cupboard() {
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        (s.food, s.food_max, s.water, s.water_max) = (100, 100, 100, 100);
        s.items[0] = (name("Stone Hatchet"), 1);
        s.items[1] = (name("Stone Pickaxe"), 1);
        s.items_len = 2;
        s.bags = 1;
        s.free_slots = 20;
        for g in [Goal::Explore, Goal::GatherWood, Goal::Build, Goal::Stash] {
            s.offer(g);
        }
        s.trees.add(10.0, 0);
        s.milestone = Milestone::Upstairs;
        assert_eq!(
            scripted.pick(&s).0,
            Goal::Build,
            "nothing to see to at home"
        );
        s.take_out = true;
        assert_eq!(
            scripted.pick(&s).0,
            Goal::Stash,
            "the box has what the base needs"
        );
        s.take_out = false;
        s.feed = true;
        assert_eq!(scripted.pick(&s).0, Goal::Stash, "the cupboard runs low");
        s.feed = false;
        s.free_slots = SCRIPTED_STASH_FREE_SLOTS;
        assert_eq!(scripted.pick(&s).0, Goal::Stash, "the pack is nearly full");
        // Not offered (no box, or a visit just failed): not chosen.
        s.options_len = 0;
        s.offer(Goal::Build);
        assert_eq!(scripted.pick(&s).0, Goal::Build);
        let v = s.to_json();
        assert_eq!(v["home"]["state"], "none");
        assert_eq!(v["cupboard_needs_feeding"], false);
    }

    /// Home under attack comes before everything but running and healing,
    /// mending a quiet one after the meters; a raid goes at night, ahead of
    /// the base's own work.
    #[test]
    fn the_playbook_defends_home_first_and_raids_by_night() {
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        (s.food, s.food_max, s.water, s.water_max) = (30, 100, 30, 100);
        s.items[0] = (name("Stone Hatchet"), 1);
        s.items[1] = (name("Stone Pickaxe"), 1);
        s.items_len = 2;
        s.bags = 1;
        s.free_slots = 20;
        for g in [Goal::Explore, Goal::Eat, Goal::Build, Goal::Raid] {
            s.offer(g);
        }
        s.milestone = Milestone::Upstairs;
        assert_eq!(scripted.pick(&s).0, Goal::Eat, "hungry, home is fine");
        s.offer(Goal::Defend);
        s.home.damaged = true;
        assert_eq!(scripted.pick(&s).0, Goal::Eat, "food before mending");
        s.home.attacked = true;
        assert_eq!(scripted.pick(&s).0, Goal::Defend, "home before food");
        s.options_len = 0;
        (s.food, s.water) = (100, 100);
        for g in [Goal::Explore, Goal::Build, Goal::Raid] {
            s.offer(g);
        }
        assert_eq!(scripted.pick(&s).0, Goal::Build, "by day, the base");
        s.night = true;
        assert_eq!(scripted.pick(&s).0, Goal::Raid, "by night, a raid");
        s.last = Some(Report {
            goal: Goal::Raid,
            outcome: Outcome::Done,
            gained: 300,
            secs: 40,
            by: By::Mind,
        });
        s.offer(Goal::GoHome);
        assert_eq!(scripted.pick(&s).0, Goal::GoHome, "then home with the take");
        s.raid.add(80.0, 2);
        let v = s.to_json();
        assert_eq!(v["raid_targets"]["count"], 1);
        assert_eq!(v["raid_targets"]["bearing"], "right");
        assert_eq!(v["raid_owner"], "unknown");
        s.raid_owner = OwnerSeen::Asleep;
        assert_eq!(s.to_json()["raid_owner"], "asleep");
    }

    /// The stations: fragments for the bench come from loot until a
    /// furnace stands; the furnace's fuel is crafted from what the pack
    /// holds, its fat hunted where an animal is in view; ore is smelted at
    /// the furnace before anything else is built; and a barrel or crate
    /// close by is taken on the way.
    #[test]
    fn the_playbook_loots_for_the_bench_and_smelts_at_the_furnace() {
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        (s.food, s.food_max, s.water, s.water_max) = (100, 100, 100, 100);
        s.items[0] = (name("Stone Hatchet"), 1);
        s.items[1] = (name("Stone Pickaxe"), 1);
        s.items_len = 2;
        s.bags = 1;
        s.free_slots = 20;
        for g in [Goal::Explore, Goal::GatherWood, Goal::Hunt, Goal::Loot] {
            s.offer(g);
        }
        s.trees.add(10.0, 0);
        s.milestone = Milestone::Bench;
        s.needs[0] = (name("Metal Fragments"), 100);
        s.needs_len = 1;
        s.raw[0] = s.needs[0];
        s.raw_len = 1;
        assert_eq!(scripted.pick(&s).0, Goal::Loot, "fragments are loot");
        // The furnace: fuel made from the pack when it can be...
        s.milestone = Milestone::Furnace;
        s.needs[0] = (name("Low Grade Fuel"), 50);
        s.raw[0] = (name("Animal Fat"), 39);
        s.raw[1] = (name("Cloth"), 13);
        s.raw_len = 2;
        let fuel = name("Low Grade Fuel");
        s.craftable[0] = fuel;
        s.craftable_len = 1;
        s.offer(Goal::Craft(fuel));
        assert_eq!(scripted.pick(&s).0, Goal::Craft(fuel));
        // ...else its fat hunted, with an animal in view, or looted.
        s.craftable_len = 0;
        s.animals.add(20.0, 1);
        assert_eq!(scripted.pick(&s).0, Goal::Hunt);
        s.animals = Sighting::default();
        assert_eq!(scripted.pick(&s).0, Goal::Loot);
        // Ore and a furnace: smelted first.
        s.furnace = true;
        s.items[2] = (name("Metal Ore"), 60);
        s.items_len = 3;
        let frags = name("Metal Fragments");
        s.craftable[0] = frags;
        s.craftable_len = 1;
        s.offer(Goal::Craft(frags));
        assert_eq!(scripted.pick(&s).0, Goal::Craft(frags));
        // A finished base: a loot run for junk and parts, turn about with
        // topping up the stock at home; a barrel close by, taken on the way.
        s.items_len = 2;
        s.milestone = Milestone::Done;
        assert_eq!(scripted.pick(&s).0, Goal::Loot);
        s.last = Some(Report {
            goal: Goal::Loot,
            outcome: Outcome::Done,
            gained: 3,
            secs: 90,
            by: By::Mind,
        });
        assert_eq!(scripted.pick(&s).0, Goal::GatherWood);
        s.loot.add(25.0, 0);
        assert_eq!(scripted.pick(&s).0, Goal::Loot);
        let v = s.to_json();
        assert_eq!(v["stations"]["furnace"], true);
        assert_eq!(v["loot_known"]["count"], 1);
        assert_eq!(Goal::Loot.label().as_str(), "loot");
    }

    /// Tools, a bag down, fed and whole: the playbook's own turns.
    fn settled_body() -> Summary {
        let mut s = Summary::EMPTY;
        (s.food, s.food_max, s.water, s.water_max) = (100, 100, 100, 100);
        (s.hp, s.hp_max) = (100, 100);
        s.items[0] = (name("Stone Hatchet"), 1);
        s.items[1] = (name("Stone Pickaxe"), 1);
        s.items_len = 2;
        s.bags = 1;
        s.free_slots = 20;
        s
    }

    /// Gathering has a reason (2026-10-25 bench: 7,000 wood in a box and a
    /// body felling more): past the reserve, pack and box together, nothing
    /// is gathered for its own sake, ore only with a furnace to smelt it,
    /// and a need not in view is looked for rather than swapped for what is.
    #[test]
    fn the_playbook_gathers_what_it_needs_and_stops_at_the_reserve() {
        let mut scripted = Scripted::default();
        let mut s = settled_body();
        for g in [
            Goal::Explore,
            Goal::GatherWood,
            Goal::GatherStone,
            Goal::GatherOre,
            Goal::GatherHemp,
        ] {
            s.offer(g);
        }
        s.trees.add(10.0, 0);
        s.stone_nodes.add(10.0, 0);
        s.ore_nodes.add(10.0, 0);
        s.milestone = Milestone::Done;
        assert!(matches!(
            scripted.pick(&s).0,
            Goal::GatherWood | Goal::GatherStone
        ));
        s.stored[0] = (name("Wood"), 7000);
        s.stored[1] = (name("Stone"), 2000);
        s.stored_len = 2;
        assert!(!s.stock_low("Wood") && s.stock_low("Metal Ore"));
        assert_eq!(
            scripted.pick(&s).0,
            Goal::Explore,
            "ore is weight with no furnace"
        );
        s.furnace = true;
        assert_eq!(scripted.pick(&s).0, Goal::GatherOre);
        // The base short of cloth, none in view, trees and stone in front
        // of it: it goes looking for hemp, then farther afield.
        s.furnace = false;
        s.milestone = Milestone::Doors;
        s.needs[0] = (name("Cloth"), 30);
        s.needs_len = 1;
        s.raw[0] = s.needs[0];
        s.raw_len = 1;
        s.stored_len = 0;
        let (goal, why) = scripted.pick(&s);
        assert_eq!(goal, Goal::GatherHemp);
        assert!(why.contains("looking"), "{why}");
        s.last = Some(Report {
            goal: Goal::GatherHemp,
            outcome: Outcome::Failed(Why::NotFound),
            gained: 0,
            secs: 20,
            by: By::Mind,
        });
        assert_eq!(scripted.pick(&s).0, Goal::Explore);
        // A carcass pays cloth too.
        s.offer(Goal::Hunt);
        s.animals.add(30.0, 2);
        assert_eq!(scripted.pick(&s).0, Goal::Hunt);
    }

    /// Short of junk with a pack of wood past what it keeps, THE GATE close:
    /// SALVAGE takes the surplus.
    #[test]
    fn the_playbook_sells_its_surplus_for_the_junk_it_needs() {
        let mut scripted = Scripted::default();
        let mut s = settled_body();
        s.items[2] = (name("Wood"), 3200);
        s.items_len = 3;
        s.milestone = Milestone::MetalTools;
        s.needs[0] = (name("Junk"), 120);
        s.needs_len = 1;
        s.raw[0] = s.needs[0];
        s.raw_len = 1;
        s.gate = Some(Place {
            distance: Distance::Near,
            bearing: 0,
            metres: 80,
        });
        let sell = Goal::Sell(name("Wood"));
        s.offer(Goal::Explore);
        s.offer(sell);
        assert_eq!(scripted.pick(&s).0, sell);
        // Not the stock it keeps.
        s.items[2] = (name("Wood"), 1200);
        assert_ne!(scripted.pick(&s).0, sell);
    }

    /// A bleeding wound is dressed whatever the bar says; a cold that costs
    /// health, or a body badly hurt with nothing to dress it, goes to sit by
    /// a fire; a body just under the regen line is let mend on its own.
    #[test]
    fn the_playbook_dresses_a_bleed_and_warms_by_a_fire() {
        let mut scripted = Scripted::default();
        let mut s = settled_body();
        s.offer(Goal::Explore);
        s.condition.bleed = 12;
        s.hp = 92;
        s.offer(Goal::Heal);
        assert_eq!(scripted.pick(&s).0, Goal::Heal);
        s.withdraw(Goal::Heal);
        let bandage = name("Bandage");
        s.craftable[0] = bandage;
        s.craftable_len = 1;
        s.offer(Goal::Craft(bandage));
        assert_eq!(scripted.pick(&s).0, Goal::Craft(bandage));
        s.condition.bleed = 0;
        s.hp = 50;
        s.offer(Goal::Warm);
        assert_ne!(
            scripted.pick(&s).0,
            Goal::Warm,
            "natural regen mends to 60 %"
        );
        s.hp = 20;
        assert_eq!(scripted.pick(&s).0, Goal::Warm);
        s.hp = 90;
        s.condition.cold_hurting = true;
        assert_ne!(
            scripted.pick(&s).0,
            Goal::Warm,
            "health to spare: it works on"
        );
        s.hp = 50;
        assert_eq!(scripted.pick(&s).0, Goal::Warm);
        let v = s.to_json();
        assert_eq!(v["condition"]["cold_hurting"], true);
        assert_eq!(v["condition"]["bleeding"], false);
    }

    /// Hungry with no room for a berry: the stone it carries goes for a meal,
    /// however far the stall. A guard starved on its feet under four thousand
    /// of it, on its round.
    #[test]
    fn a_full_pack_does_not_starve_a_guard() {
        let mut scripted = Scripted::default();
        let mut s = settled_body();
        (s.society.set, s.society.role) = (true, Role::Guard);
        s.food = s.food_max / 10;
        let stone = Goal::Sell(name("Stone"));
        s.items[0] = (name("Stone"), 4102);
        s.items_len = 1;
        s.offer(Goal::Patrol);
        s.offer(stone);
        assert_eq!(scripted.pick(&s).0, stone);
        // A founder keeps its stone: that is its walls.
        s.society.role = Role::Founder;
        assert_ne!(scripted.pick(&s).0, stone);
        // With room for one, a look for a bush here comes first.
        s.society.role = Role::Guard;
        s.offer(Goal::Forage);
        assert_eq!(scripted.pick(&s).0, Goal::Forage);
    }

    /// Cold and with the cloth for it, a body makes itself something to wear
    /// before it sits by any fire, but not in front of trouble; a crewmate
    /// with its bag down dresses whatever the weather. A wolf at its heels is
    /// stood up to, not run from.
    #[test]
    fn the_playbook_dresses_and_stands_up_to_wolves() {
        let mut scripted = Scripted::default();
        let mut s = settled_body();
        let gloves = name(CLOTHES[1]);
        for g in [Goal::Explore, Goal::Warm, Goal::Craft(gloves), Goal::Flee] {
            s.offer(g);
        }
        (s.craftable[0], s.craftable_len) = (gloves, 1);
        (s.hp, s.condition.cold_hurting) = (50, true);
        assert_eq!(scripted.pick(&s).0, Goal::Craft(gloves));
        s.threats_len = 1;
        assert_ne!(scripted.pick(&s).0, Goal::Craft(gloves));
        (s.hp, s.hits) = (20, 1);
        s.animals.add(3.0, 0);
        assert_eq!(scripted.pick(&s).0, Goal::Flee);
        s.threats[0].arms = Arms::Teeth;
        assert_ne!(scripted.pick(&s).0, Goal::Flee);
        // Its cloth is its base's, unless it is somebody else's base.
        let mut s = settled_body();
        s.offer(Goal::Craft(gloves));
        (s.craftable[0], s.craftable_len) = (gloves, 1);
        assert_ne!(scripted.pick(&s).0, Goal::Craft(gloves));
        (s.society.set, s.society.role) = (true, Role::Farmer);
        assert_eq!(scripted.pick(&s).0, Goal::Craft(gloves));
    }

    /// Its base done, the open works' quotas are its grind: the one its next
    /// gear waits on first, gathered for in view and fed once the pack
    /// carries a walk's worth.
    #[test]
    fn the_playbook_feeds_the_work_its_gear_waits_on() {
        let mut scripted = Scripted::default();
        let mut s = settled_body();
        for g in [Goal::Explore, Goal::GatherWood, Goal::GatherStone] {
            s.offer(g);
        }
        s.trees.add(10.0, 0);
        s.stone_nodes.add(12.0, 0);
        s.stored[0] = (name("Wood"), 5000);
        s.stored[1] = (name("Stone"), 5000);
        s.stored_len = 2;
        s.milestone = Milestone::Done;
        let open = sim_core::works::WORK_OPEN;
        let work = |n: &str, need: &str, count: u32| {
            let mut w = WorkSense {
                name: name(n),
                state: open,
                ..WorkSense::EMPTY
            };
            w.needs[0] = (name(need), count);
            w.needs_len = 1;
            w
        };
        s.works[0] = work("THE LAPIS WELLS", "Wood", 60000);
        s.works[1] = work("THE CRUCIBLE", "Stone", 60000);
        s.works_len = 2;
        assert_eq!(
            scripted.pick(&s).0,
            Goal::GatherWood,
            "any open work's quota"
        );
        s.held_by = Some(name("THE CRUCIBLE"));
        let (goal, why) = scripted.pick(&s);
        assert_eq!(goal, Goal::GatherStone);
        assert!(why.contains("waits on"), "{why}");
        s.offer(Goal::FeedWork);
        s.items[2] = (name("Stone"), 400);
        s.items_len = 3;
        assert_eq!(
            scripted.pick(&s).0,
            Goal::GatherStone,
            "not a walk's worth yet"
        );
        s.items[2] = (name("Stone"), 1200);
        assert_eq!(scripted.pick(&s).0, Goal::FeedWork);
        assert_eq!(s.to_json()["base_next"]["waiting_on_work"], "THE CRUCIBLE");
    }

    /// What THE SEVERED GATE takes is made and gone for, and carried there by
    /// the load, never a can at a time: fuel from a hundred, fragments
    /// smelted from ore in view, parts out of crates.
    #[test]
    fn the_gate_s_quota_is_carried_by_the_load() {
        let mut s = settled_body();
        s.milestone = Milestone::Done;
        s.furnace = true;
        s.works[0] = WorkSense {
            name: name("THE SEVERED GATE"),
            state: sim_core::works::WORK_OPEN,
            ..WorkSense::EMPTY
        };
        for (i, need) in ["Metal Fragments", "Low Grade Fuel", "Gears", "Tech Trash"]
            .into_iter()
            .enumerate()
        {
            s.works[0].needs[i] = (name(need), 5_000);
        }
        s.works[0].needs_len = 4;
        s.works_len = 1;
        for g in [Goal::FeedWork, Goal::Hunt, Goal::GatherOre, Goal::Loot] {
            s.offer(g);
        }
        let run = |s: &Summary| work_run(s).map(|p| p.0);
        s.items_len = 1;
        for (item, short, load) in [
            ("Low Grade Fuel", 99, 100),
            ("Metal Fragments", 199, 200),
            ("Gears", 2, 3),
            ("Tech Trash", 2, 3),
        ] {
            for (n, feeds) in [(1, false), (short, false), (load, true)] {
                s.items[0] = (name(item), n);
                assert_eq!(run(&s) == Some(Goal::FeedWork), feeds, "{n} {item}");
            }
        }
        // The last of a line is worth a walk however little it is.
        s.works[0].needs[1].1 = 1;
        s.items[0] = (name("Low Grade Fuel"), 1);
        assert_eq!(run(&s), Some(Goal::FeedWork));
        s.items_len = 0;
        s.ore_nodes.add(12.0, 0);
        assert_eq!(run(&s), Some(Goal::GatherOre));
        s.craftable[0] = name("Metal Fragments");
        s.craftable_len = 1;
        s.offer(Goal::Craft(name("Metal Fragments")));
        assert_eq!(run(&s), Some(Goal::Craft(name("Metal Fragments"))));
        s.craftable_len = 0;
        s.ore_nodes = Sighting::default();
        assert_eq!(run(&s), Some(Goal::Hunt), "fat for the fuel");
        // Fat and no cloth: hemp in view, else the cloth off an animal.
        let content = content::Content::from_sources(&crate::agent::wiki::SOURCES).unwrap();
        let fuel = |r: &&content::schema::Recipe| r.id == "recipe.lowgrade";
        let fuel = content.recipes.iter().find(fuel).unwrap();
        assert_eq!(fuel.inputs[0].count, FUEL_FAT);
        s.items[0] = (name("Animal Fat"), FUEL_FAT);
        s.items_len = 1;
        s.offer(Goal::GatherHemp);
        assert_eq!(run(&s), Some(Goal::Hunt), "no hemp in view");
        s.hemp.add(15.0, 0);
        assert_eq!(run(&s), Some(Goal::GatherHemp), "cloth for the fuel");
        s.items[0].1 = FUEL_FAT - 1;
        assert_eq!(run(&s), Some(Goal::Hunt), "it is fat it lacks");
        (s.items_len, s.hemp) = (0, Sighting::default());
        s.withdraw(Goal::Hunt);
        assert_eq!(run(&s), Some(Goal::Loot));
        s.last = Some(Report {
            goal: Goal::Loot,
            outcome: Outcome::Done,
            gained: 3,
            secs: 60,
            by: By::Mind,
        });
        assert_eq!(run(&s), None, "turn about with the rest of its work");
    }

    /// The last quarter of an hour: called, it goes up over everything but
    /// its own life; too hurt to climb, it does not; up there it stands until
    /// the hour, and once that is gone its playbook is its own again.
    #[test]
    fn the_playbook_goes_up_for_the_hour_and_stands_there() {
        let go = Goal::Go(name("THE BROKEN CROWN"));
        let mut s = settled_body();
        s.home.attacked = true;
        for g in [
            Goal::Explore,
            Goal::Defend,
            Goal::Wait,
            Goal::Flee,
            Goal::Heal,
        ] {
            s.offer(g);
        }
        s.crown = CrownSense {
            name: name("THE BROKEN CROWN"),
            fed: true,
            free: true,
            ..CrownSense::NONE
        };
        let pick = |s: &Summary| Scripted::default().pick(s).0;
        assert_eq!(pick(&s), Goal::Defend, "not its time, up there or not");
        s.crown.call = true;
        s.offer(go);
        assert_eq!(pick(&s), go);
        let whole = s.hp;
        s.hp = s.hp_max * 45 / 100;
        assert_ne!(pick(&s), go, "too hurt for the green");
        s.hp = whole;
        s.crown.hold = true;
        assert_eq!(pick(&s), Goal::Wait, "its place up there");
        s.hits = 1;
        s.hp = s.hp_max / 10;
        s.players.add(5.0, 0);
        assert_eq!(pick(&s), Goal::Flee, "its life first");
        s.crown = CrownSense::NONE;
        (s.hits, s.hp) = (0, whole);
        assert_eq!(pick(&s), Goal::Defend, "the hour is gone");
    }

    /// The last day: a load of what the crown takes goes up before any job
    /// at home, and short of one it makes or buys what the quota lacks. A
    /// body with no home yet builds first, and a mind is told the crown's
    /// state and its hour and nothing else of it.
    #[test]
    fn the_playbook_feeds_the_crown_and_says_no_more_than_its_hour() {
        let mut s = settled_body();
        let fuel = name("Low Grade Fuel");
        for g in [Goal::Explore, Goal::Buy(fuel), Goal::FeedWork] {
            s.offer(g);
        }
        (s.crown.name, s.crown.free) = (name("THE BROKEN CROWN"), true);
        let mut w = WorkSense {
            name: s.crown.name,
            state: sim_core::works::WORK_OPEN,
            tankless: true,
            finale: true,
            opens_in_min: 90,
            ..WorkSense::EMPTY
        };
        (w.needs[0], w.needs[1], w.needs_len) = ((name("Gunpowder"), 3000), (fuel, 2500), 2);
        (s.works[0], s.works_len) = (w, 1);
        s.milestone = Milestone::Shell;
        assert_eq!(crown_work(&s), None, "its base first");
        s.milestone = Milestone::Done;
        let pick = |s: &Summary| Scripted::default().pick(s).0;
        assert_eq!(pick(&s), Goal::Buy(fuel));
        (s.craftable[0], s.craftable_len) = (name("Gunpowder"), 1);
        assert_eq!(pick(&s), Goal::Craft(name("Gunpowder")));
        s.crown.keep_powder = true;
        assert_eq!(pick(&s), Goal::Buy(fuel), "none made it would not give");
        s.crown.load = true;
        assert_eq!(pick(&s), Goal::FeedWork);
        // In a person's base, their chest comes first.
        let mut mate = s;
        (mate.crown.free, mate.team.lives_there) = (false, true);
        (mate.team.home.count, mate.team.home_has_needs) = (1, true);
        mate.offer(Goal::Deliver);
        assert_eq!(pick(&mate), Goal::Deliver);
        mate.team.home_has_needs = false;
        assert_eq!(pick(&mate), Goal::FeedWork);
        // What lies in crates is looked for turn about with its own job.
        let mut t = s;
        (t.crown.load, t.craftable_len) = (false, 0);
        t.works[0].needs[1] = (name("Bright Draught"), 6);
        t.offer(Goal::Loot);
        assert_eq!(crown_work(&t).map(|p| p.0), Some(Goal::Loot));
        t.last = Some(Report {
            goal: Goal::Loot,
            outcome: Outcome::Done,
            gained: 0,
            secs: 60,
            by: By::Mind,
        });
        assert_eq!(crown_work(&t), None);

        let v = s.places_json();
        assert_eq!(
            v["works"][0]["state"],
            "open: takes deposits; its hour is in 90 min"
        );
        s.works[0].state = sim_core::works::WORK_COUNTDOWN;
        let v = s.places_json();
        assert_eq!(v["works"][0]["state"], "quota met: its hour is in 90 min");
    }

    /// THE SEVERED GATE has no tank: lit, it is open for the rest of the
    /// wipe, with no fuel to name. A countdown says whether a quota paid
    /// for it or its own hour came, and how long is left; the vaults read
    /// sealed until the Gate is open.
    #[test]
    fn the_gate_reads_open_and_a_countdown_says_what_started_it() {
        use sim_core::works::{WORK_COUNTDOWN, WORK_LIT};
        let mut s = Summary::EMPTY;
        s.works[0] = WorkSense {
            name: name("THE SEVERED GATE"),
            state: WORK_COUNTDOWN,
            tankless: true,
            opens_in_min: 42,
            ..WorkSense::EMPTY
        };
        s.works[1] = WorkSense {
            name: name("THE CRUCIBLE"),
            state: WORK_LIT,
            fuel: name("Wood"),
            fuel_room: 300,
            ..WorkSense::EMPTY
        };
        s.works[2] = WorkSense {
            name: name("THE EXCHANGE"),
            state: WORK_COUNTDOWN,
            paid: true,
            opens_in_min: 5,
            ..WorkSense::EMPTY
        };
        s.works_len = 3;
        let v = s.places_json();
        let works = &v["works"];
        assert_eq!(
            works[0]["state"],
            "counting down to its own hour: opens in 42 min"
        );
        assert!(!works[0]["state"].as_str().unwrap().contains("quota"));
        assert_eq!(works[1]["state"], "lit: burns fuel");
        assert_eq!(works[1]["fuel"], json!({"name": "Wood", "room": 300}));
        assert_eq!(
            works[2]["state"],
            "counting down: quota met, lights in 5 min"
        );
        assert!(v["vaults"].as_str().unwrap().starts_with("sealed"));

        s.works[0].state = WORK_LIT;
        s.gate_open = true;
        let v = s.places_json();
        assert_eq!(v["works"][0]["state"], "open: for the rest of the wipe");
        assert!(v["works"][0]["fuel"].is_null(), "no tank, no fuel");
        assert!(v["vaults"].as_str().unwrap().starts_with("open"));
    }

    /// `loot` and `feed` on team chat are a run each, once: a crew body
    /// takes it, says so, and does not head home instead.
    #[test]
    fn a_crew_body_loots_and_feeds_the_works_when_told() {
        let mut scripted = Scripted::default();
        let mut s = Summary::EMPTY;
        for g in [Goal::Explore, Goal::Loot] {
            s.offer(g);
        }
        (s.food_max, s.water_max, s.food, s.water) = (100, 100, 100, 100);
        s.free_slots = 20;
        s.team.mates = 1;
        s.team.awake.add(6.0, 0);
        let mut ask = |s: &mut Summary, text: &str| {
            s.heard.clear();
            s.heard.push(heard(protocol::Channel::Team, text, false));
            scripted.decide(s).unwrap()
        };
        let c = ask(&mut s, "all loot");
        assert_eq!(
            (c.goal, said(&c).as_deref()),
            (Goal::Loot, Some("on it: loot"))
        );
        let c = ask(&mut s, "feed the works");
        assert_eq!(said(&c).as_deref(), Some("can't right now"), "not offered");
        assert_ne!(c.goal, Goal::GoHome);
        s.offer(Goal::FeedWork);
        let c = ask(&mut s, "deposit for the quota");
        assert_eq!(
            (c.goal, said(&c).as_deref()),
            (Goal::FeedWork, Some("on it: the works"))
        );
        let c = ask(&mut s, "meet me at the gate");
        assert!(said(&c).is_none(), "no order");
    }

    /// `missing` shows the subtraction, not only its answer: 500 Wood in
    /// the pack beside 90 missing read as a wrong number (#569, #572)
    /// until the 590 the shell costs was said beside them.
    #[test]
    fn base_next_missing_shows_what_the_count_is_made_of() {
        let mut s = Summary::EMPTY;
        s.needs[0] = (name("Wood"), 90);
        s.needs_parts[0] = (590, 500, 0);
        s.needs[1] = (name("Stone"), 30);
        s.needs_parts[1] = (100, 40, 30);
        s.needs_len = 2;
        let missing = &s.to_json()["base_next"]["missing"];
        assert_eq!(
            missing[0],
            json!({"name": "Wood", "count": 90, "costs": 590, "you_carry": 500, "boxed": 0})
        );
        for row in missing.as_array().unwrap() {
            let n = |k: &str| row[k].as_u64().unwrap();
            assert_eq!(
                n("count"),
                n("costs") - n("you_carry") - n("boxed"),
                "{row}"
            );
        }
        assert_eq!(missing.as_array().unwrap().len(), 2);
    }
}
