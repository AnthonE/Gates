//! The works (`ARC.md` F1–F3): the island's broken machines, which the whole
//! server switches back on by pouring materials into them.
//!
//! A work is **sealed** until its opening hour, then **open** to deposits.
//! When every input on its quota is met it is **lit**:
//! - its *floor* unlock is set for the rest of the wipe;
//! - its tank is filled, so its *ceiling* unlock holds while there is fuel;
//! - the fuel burns every hour, slower on a quiet shard, and anyone may top
//!   it up.
//!
//! An unpaid work lights itself at its fallback hour with an empty tank, so
//! the floor is guaranteed and only the ceiling is contested
//! (`WORLD.md` §4.3).
//!
//! A work with a **countdown** (THE SEVERED GATE, act III) does not light on
//! the deposit that meets its quota: it counts down for `countdown` ticks and
//! lights when that runs out, so the whole island hears it coming. Unpaid, it
//! starts counting that long before its fallback hour, and still lights on
//! the posted hour.
//!
//! A **finale** ([`ACT_FINALE`], THE BROKEN CROWN) is how a wipe ends. It
//! waits its whole window out whatever is paid and has its hour on one tick
//! for everybody: fed, it goes ([`WORK_EV_LIT`]); not fed, it goes dark
//! ([`WORK_EV_EMBERS`]) and never lights itself. On a shard with a wipe
//! schedule that tick is set off the wipe's ([`WorksContent::end_at`]).
//!
//! Every unlock is global: it is a bit in [`Works::unlocks`], and a recipe
//! names the bit it needs (`craft.rs`). Effects are content rows turning a
//! knob code ([`knob_pct`]), never a `match` on which work it was
//! (`WORLD.md` §5.4).
//!
//! The arc clock is the world's own tick: a wipe is a fresh world, which
//! starts at tick 0, and a saved world keeps its tick (`worldsave.rs`).
//! Content writes the hours for one length of wipe; the server fits them to
//! its own at boot ([`WorksContent::fit`]).
//!
//! **Extraction is a work too** (`WORLD.md` §4.4: one machine, not two).
//! The work whose floor is [`WorksContent::extract_unlock`] is the exchange:
//! once it is lit — by its quota or its fallback hour — carried coin can be
//! put through its terminal and leaves the island for the player's wallet
//! ([`extract`]). Its ceiling turns [`KNOB_EXTRACT_PCT`], so feeding it
//! raises how much may leave.

use crate::craft::{inv_count, inv_take};
use crate::limits::{
    MAX_ARC_EFFECTS, MAX_UNLOCKS, MAX_WORKS, MAX_WORK_CREDITS, MAX_WORK_INPUTS, TICK_HZ,
};
use crate::spot::Spot;
use crate::terrain::Haven;
use crate::world::{EventQueue, Player, EV_ARC_REFUSED, EV_EXTRACTED, EV_GAVE, EV_WORK};

/// Not open yet.
pub const WORK_SEALED: u8 = 0;
/// Taking deposits.
pub const WORK_OPEN: u8 = 1;
/// Burning: its floor holds, and its ceiling while the tank has fuel.
pub const WORK_LIT: u8 = 2;
/// Its quota is met (or its fallback hour is near) and it lights at
/// [`Work::lit_at`]: a work with a countdown, between OPEN and LIT. Holds
/// nothing yet.
pub const WORK_COUNTDOWN: u8 = 3;
/// The highest state.
pub const WORK_STATE_MAX: u8 = WORK_COUNTDOWN;

/// `EV_WORK.b`: it opened for deposits.
pub const WORK_EV_OPENED: u32 = 1;
/// Its quota was met; `c` is who put the last of it in.
pub const WORK_EV_LIT: u32 = 2;
/// Nobody paid, and its fallback hour lit it with an empty tank.
pub const WORK_EV_FALLBACK: u32 = 3;
/// Its tank ran dry: the ceiling is off. A finale's: its hour came and it
/// was not fed.
pub const WORK_EV_EMBERS: u32 = 4;
/// Fuel went into a dry tank, at least [`rekindle_min`]; `c` is who.
pub const WORK_EV_REKINDLED: u32 = 5;
/// Its countdown started; `c` is who put the last of the quota in, 0 when
/// its fallback hour started it.
pub const WORK_EV_COUNTDOWN: u32 = 6;
/// Its convoy (`convoy.rs`): `c` is [`CONVOY_OUT`] when a column sets out
/// for it, over the low byte the road it is on (`convoy::point`), or
/// [`CONVOY_IN`] when the last of a column came in with its load.
pub const WORK_EV_CONVOY: u32 = 7;
pub const WORK_EV_MAX: u32 = WORK_EV_CONVOY;
/// `EV_WORK.c` under [`WORK_EV_CONVOY`], its low byte.
pub const CONVOY_OUT: u32 = 0;
pub const CONVOY_IN: u32 = 1;
/// No work is fed by convoys.
pub const NO_CONVOY: u8 = u8::MAX;

/// The act THE SEVERED GATE is (`ARC.md` §2): lighting a work of it opens
/// the steel doors ([`gate_open_of`]) and hardens the island
/// ([`fel_tier_of`]).
pub const ACT_GATE: u8 = 3;
/// The last act, begun by the open Gate ([`act_of`]). A work of it is the
/// wipe's last day, which never stretches ([`WorksContent::fit`]).
pub const ACT_FINALE: u8 = 4;
/// The most of one input a quota may ask: 24 bits on the wire.
pub const NEED_MAX: u32 = (1 << 24) - 1;

/// How long before the wipe a finale has its hour: time to see it go.
pub const LAST_LEAD_TICKS: u64 = 75 * TICK_HZ as u64;
/// How long after its hour a finale that ends the island has whoever went
/// with it ([`crate::world::Player::taken`]): until the island is over, or it
/// is plain that it is not.
pub const TAKEN_TICKS: u64 = LAST_LEAD_TICKS + 15 * TICK_HZ as u64;

/// `Command::Arc` ops. One action carries every arc verb.
/// Put what you carry toward work `target`'s quota: input `arg`, or every
/// input with [`ARG_ALL`].
pub const OP_DEPOSIT: u8 = 0;
/// Top up lit work `target`'s tank.
pub const OP_FUEL: u8 = 1;
/// The highest deposit op this module answers; `lore.rs` and `mech.rs` own
/// the ones after it.
pub const OP_MAX: u8 = OP_FUEL;
/// Put carried coin through the exchange `target` (`Command::Extract`). It
/// rides the action lane as an arc op, and the server turns it into the
/// command with the wallet's allowance (`server::core`).
pub const OP_EXTRACT: u8 = 5;
/// `arg` for every input at once.
pub const ARG_ALL: u8 = 0xFF;

/// Refusals, `EV_ARC_REFUSED.b`. One family for every arc verb.
pub const REFUSE_A_KIND: u32 = 1;
/// Not at the work.
pub const REFUSE_A_REACH: u32 = 2;
/// Not open yet.
pub const REFUSE_A_SEALED: u32 = 3;
/// You carry nothing it still needs (or too little fuel to relight a dry
/// tank, [`rekindle_min`]).
pub const REFUSE_A_NOTHING: u32 = 4;
/// Already burning: it takes fuel now, not its quota.
pub const REFUSE_A_LIT: u32 = 5;
/// Fuel for a work that is not burning yet.
pub const REFUSE_A_COLD: u32 = 6;
/// The tank is full.
pub const REFUSE_A_FULL: u32 = 7;
/// A mechanism resting after a solve (`mech.rs`).
pub const REFUSE_A_RESTING: u32 = 8;
/// The exchange has not opened: nothing leaves the island yet.
pub const REFUSE_A_SHUT: u32 = 9;
/// This wallet has taken out all the wipe allows (or has no wallet).
pub const REFUSE_A_CAP: u32 = 10;
/// Its quota is met and it is counting down: nothing more goes in.
pub const REFUSE_A_COUNTING: u32 = 11;
/// The ziggurat's coffer (`beacon.rs`): too early in the wipe, resting, or
/// the crown's day.
pub const REFUSE_A_COFFER: u32 = 12;
pub const REFUSE_A_MAX: u32 = REFUSE_A_COFFER;

/// How close to a work's terminal a deposit must be, metres.
pub const WORK_REACH_M: f32 = 4.0;
/// A dry tank relights only on a tenth of a full one ([`rekindle_min`]).
const REKINDLE_DIV: u32 = 10;
/// How often works open, light and burn: every ten seconds.
pub const WORKS_PERIOD_TICKS: u64 = 10 * TICK_HZ as u64;
/// Which tick of the period, so the sweep does not share one with the
/// oven's stride.
const WORKS_PHASE: u64 = 7;
/// Periods an hour.
const PERIODS_PER_HOUR: u32 = (3600 * TICK_HZ as u64 / WORKS_PERIOD_TICKS) as u32;

/// An unlock code: bit + 1, so a recipe's zero means "needs nothing".
pub const NO_UNLOCK: u8 = 0;

/// Knob codes a ceiling can turn, by per cent (100 = unchanged).
/// Furnace smelting speed (`oven.rs`).
pub const KNOB_SMELT_PCT: u8 = 0;
/// How fast a bandage's or medkit's heal lands (`survival::consume`).
pub const KNOB_HEAL_PCT: u8 = 1;
/// How fast a research table studies (`research::table_sweep`).
pub const KNOB_RESEARCH_PCT: u8 = 2;
/// What a swing at a node pays (`gather::land`).
pub const KNOB_GATHER_PCT: u8 = 3;
/// How much coin a wallet may take out through the exchange this wipe
/// (`server::standings`, applied to `extract_cap`).
pub const KNOB_EXTRACT_PCT: u8 = 4;
/// How far every animal notices, per cent: its fright and hunting range and
/// every noise it hears (`mob::MobContent::roused`). The open Gate's: what
/// leaks out hears a noisy base from further off (`ARC.md` §2, act III).
pub const KNOB_NOTICE_PCT: u8 = 5;
pub const KNOB_MAX: u8 = KNOB_NOTICE_PCT;

/// One quota line: `need` of `item`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkInput {
    pub item: u16,
    pub need: u32,
}

/// One work, baked from `content/arc.toml`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkDef {
    /// Where its terminal stands.
    pub spot: Spot,
    /// The act it belongs to (`ARC.md` §2).
    pub act: u8,
    /// The tick deposits open.
    pub opens_at: u64,
    /// The tick it lights itself if nobody paid.
    pub fallback_at: u64,
    /// Ticks between its quota being met and it lighting; 0 lights on the
    /// deposit that meets it.
    pub countdown: u64,
    /// The island ends [`LAST_LEAD_TICKS`] after its hour
    /// ([`WorksContent::end_at`]), so a client may count the end by it.
    pub ends: bool,
    /// Unlock codes, `NO_UNLOCK` for none.
    pub floor: u8,
    pub ceiling: u8,
    /// What its tank burns, how much it holds, and how much an hour at a
    /// busy shard.
    pub fuel: u16,
    pub fuel_max: u32,
    pub burn_per_hour: u32,
    pub n_inputs: u8,
    pub inputs: [WorkInput; MAX_WORK_INPUTS],
}

/// One effect: while `unlock` is set, `knob` runs at `pct` per cent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArcEffect {
    pub unlock: u8,
    pub knob: u8,
    pub pct: u16,
}

/// Every work and effect on the shard. Construction input like every
/// content table: `EMPTY` holds no works, so nothing is ever gated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorksContent {
    pub defs: [WorkDef; MAX_WORKS],
    pub count: u8,
    pub effects: [ArcEffect; MAX_ARC_EFFECTS],
    pub n_effects: u8,
    /// At or below this many players a tank burns at `quiet_burn_pct`; at
    /// or above `busy_players`, at full rate; linear between.
    pub quiet_players: u16,
    pub busy_players: u16,
    pub quiet_burn_pct: u16,
    /// The unlock that opens extraction, `NO_UNLOCK` for none: the work
    /// whose floor it is, is the exchange.
    pub extract_unlock: u8,
    /// The item that leaves through it (the coin, JUNK).
    pub coin: u16,
    /// The work convoys haul to (`convoy.rs`), [`NO_CONVOY`] for none: a
    /// column of `convoy_carriers` sets out every `convoy_every` ticks after
    /// it opens, while it takes deposits.
    pub convoy_work: u8,
    pub convoy_carriers: u8,
    pub convoy_every: u64,
    /// The steel door inside a lab (`lab::Seal`).
    pub seal: crate::lab::SealDef,
}

impl WorksContent {
    pub const EMPTY: WorksContent = WorksContent {
        defs: [WorkDef {
            spot: Spot {
                site: 0,
                nth: 0,
                x_cm: 0,
                y_cm: 0,
                z_cm: 0,
            },
            act: 0,
            opens_at: 0,
            fallback_at: 0,
            countdown: 0,
            ends: false,
            floor: NO_UNLOCK,
            ceiling: NO_UNLOCK,
            fuel: 0,
            fuel_max: 0,
            burn_per_hour: 0,
            n_inputs: 0,
            inputs: [WorkInput { item: 0, need: 0 }; MAX_WORK_INPUTS],
        }; MAX_WORKS],
        count: 0,
        effects: [ArcEffect {
            unlock: NO_UNLOCK,
            knob: 0,
            pct: 100,
        }; MAX_ARC_EFFECTS],
        n_effects: 0,
        quiet_players: 10,
        busy_players: 100,
        quiet_burn_pct: 100,
        extract_unlock: NO_UNLOCK,
        coin: 0,
        convoy_work: NO_CONVOY,
        convoy_carriers: 0,
        convoy_every: 0,
        seal: crate::lab::SealDef::INERT,
    };

    /// One work over the gather fixture's items, for the gates: it opens at
    /// once, takes 6 of item 0 and 2 of item 1, falls back after an hour,
    /// floors unlock 1 and ceilings unlock 2, and burns item 1.
    pub fn probe_fixture() -> Self {
        let mut c = Self::EMPTY;
        c.count = 1;
        c.defs[0] = WorkDef {
            spot: Spot {
                site: crate::spot::SITE_TOWN,
                nth: 0,
                x_cm: 0,
                y_cm: 0,
                z_cm: 0,
            },
            act: 2,
            opens_at: 0,
            fallback_at: 3600 * TICK_HZ as u64,
            countdown: 0,
            ends: false,
            floor: 1,
            ceiling: 2,
            fuel: 1,
            fuel_max: 10,
            burn_per_hour: 6,
            n_inputs: 2,
            inputs: [
                WorkInput { item: 0, need: 6 },
                WorkInput { item: 1, need: 2 },
                WorkInput::default(),
                WorkInput::default(),
            ],
        };
        c.n_effects = 1;
        c.effects[0] = ArcEffect {
            unlock: 2,
            knob: KNOB_SMELT_PCT,
            pct: 200,
        };
        c
    }

    pub fn get(&self, k: usize) -> Option<&WorkDef> {
        (k < self.count as usize).then(|| &self.defs[k])
    }

    /// Fit hours written for a `shape_h`-hour wipe to one of `wipe_h` hours:
    /// every opening, fallback and countdown, and every quota with the
    /// window it is paid in. A finale is the last day whatever the wipe's
    /// length, so it only ever shrinks. What runs in real hours stays: the
    /// tanks, their burn, and how often a convoy sets out.
    ///
    /// Construction input, called once before any tick. A saved world whose
    /// hours moved never goes back: its works keep their states and the
    /// next [`sweep`] catches them up.
    pub fn fit(&mut self, shape_h: u32, wipe_h: u32) {
        let d = shape_h as u64;
        if d == 0 {
            return;
        }
        for def in self.defs.iter_mut().take(self.count as usize) {
            let mut n = wipe_h.max(1) as u64;
            if def.is_finale() {
                n = n.min(d);
            }
            def.opens_at = def.opens_at * n / d;
            def.fallback_at = def.fallback_at * n / d;
            def.countdown = def.countdown * n / d;
            for i in def.inputs.iter_mut().take(def.n_inputs as usize) {
                i.need = (i.need as u64 * n / d).clamp(1, NEED_MAX as u64) as u32;
            }
        }
    }

    /// The first finale: how this wipe ends.
    pub fn finale(&self) -> Option<(usize, &WorkDef)> {
        self.defs
            .iter()
            .enumerate()
            .take(self.count as usize)
            .find(|(_, d)| d.is_finale())
    }

    /// The tick the island is over, as its finale has it, or never.
    pub fn over(&self) -> u64 {
        self.finale()
            .filter(|(_, d)| d.ends)
            .map_or(u64::MAX, |(_, d)| d.fallback_at + LAST_LEAD_TICKS)
    }

    /// The island ends at `wipe_tick`: every finale has its hour on
    /// [`finale_tick`], its window kept. Before the first tick at boot, and
    /// after it only by `Command::WipeAt`.
    pub fn end_at(&mut self, wipe_tick: u64) {
        let hour = finale_tick(wipe_tick);
        for def in self.defs.iter_mut().take(self.count as usize) {
            if def.is_finale() {
                def.set_window(hour, def.fallback_at.saturating_sub(def.opens_at));
                def.ends = true;
            }
        }
    }
}

/// The hour of a finale on an island that ends at `wipe_tick`: the last
/// [`sweep`] tick at least [`LAST_LEAD_TICKS`] before it.
pub fn finale_tick(wipe_tick: u64) -> u64 {
    let t = wipe_tick.saturating_sub(LAST_LEAD_TICKS).max(WORKS_PHASE);
    t - (t - WORKS_PHASE) % WORKS_PERIOD_TICKS
}

impl WorkDef {
    /// Whether it is the work a wipe ends with.
    pub fn is_finale(&self) -> bool {
        self.act >= ACT_FINALE
    }

    /// A finale's window: it opens `window` before `hour` and counts all of
    /// it, so nothing paid into it can move the hour.
    pub fn set_window(&mut self, hour: u64, window: u64) {
        self.fallback_at = hour;
        self.opens_at = hour.saturating_sub(window);
        self.countdown = hour - self.opens_at;
    }

    /// Whether every quota line is met by `got`.
    pub fn met(&self, got: &[u32; MAX_WORK_INPUTS]) -> bool {
        self.inputs
            .iter()
            .zip(got.iter())
            .take(self.n_inputs as usize)
            .all(|(i, g)| *g >= i.need)
    }
}

/// One credited giver: a player id and their share in basis points of the
/// quota (a whole quota is 10,000).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Credit {
    pub id: u32,
    pub points: u32,
}

/// One work's state. Sim state: hashed and saved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    pub state: u8,
    pub fuel: u32,
    /// The burn's remainder, in fuel × 100 per cent × periods an hour, so a
    /// tank burning a fraction of a unit a period loses nothing to rounding.
    pub burn_acc: u32,
    /// The tick it lit, or while [`WORK_COUNTDOWN`] the tick it will. On a
    /// sealed finale, the tick it went dark.
    pub lit_at: u64,
    pub got: [u32; MAX_WORK_INPUTS],
    pub credits: [Credit; MAX_WORK_CREDITS],
}

/// Bytes [`Work::to_bytes`] writes: the save and the hash.
pub const WORK_BYTES: usize = 1 + 4 + 4 + 8 + 4 * MAX_WORK_INPUTS + 8 * MAX_WORK_CREDITS;

impl Work {
    pub fn to_bytes(&self) -> [u8; WORK_BYTES] {
        let mut b = [0u8; WORK_BYTES];
        b[0] = self.state;
        b[1..5].copy_from_slice(&self.fuel.to_le_bytes());
        b[5..9].copy_from_slice(&self.burn_acc.to_le_bytes());
        b[9..17].copy_from_slice(&self.lit_at.to_le_bytes());
        let mut at = 17;
        for g in self.got {
            b[at..at + 4].copy_from_slice(&g.to_le_bytes());
            at += 4;
        }
        for c in self.credits {
            b[at..at + 4].copy_from_slice(&c.id.to_le_bytes());
            b[at + 4..at + 8].copy_from_slice(&c.points.to_le_bytes());
            at += 8;
        }
        b
    }

    pub fn from_bytes(b: &[u8; WORK_BYTES]) -> Work {
        let u32_at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes"));
        let mut w = Work {
            state: b[0],
            fuel: u32_at(1),
            burn_acc: u32_at(5),
            lit_at: u64::from_le_bytes(b[9..17].try_into().expect("8 bytes")),
            ..Work::default()
        };
        let mut at = 17;
        for g in w.got.iter_mut() {
            *g = u32_at(at);
            at += 4;
        }
        for c in w.credits.iter_mut() {
            c.id = u32_at(at);
            c.points = u32_at(at + 4);
            at += 8;
        }
        w
    }

    /// The share `id` is credited with, basis points.
    /// Every credited giver through `f` (`World::remap_player_ids`). Two
    /// rows `f` maps to one id become one, its points summed and the later
    /// row freed, so a giver is never credited twice.
    pub fn map_ids(&mut self, f: &mut impl FnMut(u32) -> u32) {
        for c in self.credits.iter_mut().filter(|c| c.points > 0) {
            c.id = f(c.id);
        }
        for i in 0..MAX_WORK_CREDITS {
            for j in i + 1..MAX_WORK_CREDITS {
                let (a, b) = (self.credits[i], self.credits[j]);
                if a.points > 0 && b.points > 0 && a.id == b.id {
                    self.credits[i].points = a.points.saturating_add(b.points);
                    self.credits[j] = Credit::default();
                }
            }
        }
    }

    pub fn points_of(&self, id: u32) -> u32 {
        self.credits
            .iter()
            .find(|c| c.points > 0 && c.id == id)
            .map_or(0, |c| c.points)
    }

    fn credit(&mut self, id: u32, points: u32) {
        if points == 0 {
            return;
        }
        if let Some(c) = self.credits.iter_mut().find(|c| c.points > 0 && c.id == id) {
            c.points = c.points.saturating_add(points);
            return;
        }
        if let Some(c) = self.credits.iter_mut().find(|c| c.points == 0) {
            *c = Credit { id, points };
            return;
        }
        let mut min = 0;
        for (i, c) in self.credits.iter().enumerate() {
            if c.points < self.credits[min].points {
                min = i;
            }
        }
        if self.credits[min].points < points {
            self.credits[min] = Credit { id, points };
        }
    }
}

/// Every work's state, slot for slot with [`WorksContent::defs`], plus the
/// unlocks they hold. Boxed in `World` (the stack posture `mobs` takes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Works {
    pub w: [Work; MAX_WORKS],
    /// Derived from `w` by [`Works::refresh`]: bit `u - 1` for every unlock
    /// code `u` a lit work holds. Not hashed or saved separately.
    pub unlocks: u32,
}

const _: () = assert!(MAX_UNLOCKS <= 32, "Works::unlocks is a u32");

impl Default for Works {
    fn default() -> Self {
        Works {
            w: [Work::default(); MAX_WORKS],
            unlocks: 0,
        }
    }
}

impl Works {
    /// Whether any work has moved off its fresh state: the hash folds the
    /// table only then, so a world with no works hashes as it always did.
    pub fn is_fresh(&self) -> bool {
        self.w.iter().all(|w| *w == Work::default())
    }

    /// Recompute `unlocks` from the works.
    pub fn refresh(&mut self, wc: &WorksContent) {
        let mut bits = 0u32;
        for (def, w) in wc.defs.iter().zip(self.w.iter()).take(wc.count as usize) {
            if w.state != WORK_LIT {
                continue;
            }
            if def.floor != NO_UNLOCK {
                bits |= 1 << (def.floor - 1);
            }
            if def.ceiling != NO_UNLOCK && w.fuel > 0 {
                bits |= 1 << (def.ceiling - 1);
            }
        }
        self.unlocks = bits;
    }

    /// The act the shard is in ([`act_of`]).
    pub fn act(&self, wc: &WorksContent) -> u8 {
        act_of(self.acts(wc))
    }

    /// Every work's `(act, state)`, what the `_of` rules read.
    fn acts<'a>(&'a self, wc: &'a WorksContent) -> impl Iterator<Item = (u8, u8)> + 'a {
        wc.defs
            .iter()
            .zip(self.w.iter())
            .take(wc.count as usize)
            .map(|(d, w)| (d.act, w.state))
    }

    /// The island's fel tier ([`fel_tier_of`]).
    pub fn fel_tier(&self, wc: &WorksContent) -> u8 {
        fel_tier_of(self.acts(wc))
    }
}

/// The act the island is in, off each work's `(act, state)`: the highest act
/// of any work that has opened, act I before any has, and the last act once
/// THE SEVERED GATE is open. **One function for both sides**
/// (`client_core::arc::ArcView::act`).
pub fn act_of(works: impl Iterator<Item = (u8, u8)>) -> u8 {
    let mut act = 1;
    for w in works {
        if w.1 != WORK_SEALED {
            act = act.max(w.0);
        }
        if opened_gate(w) {
            act = act.max(ACT_FINALE);
        }
    }
    act
}

/// Whether a work's `(act, state)` is THE SEVERED GATE, open.
fn opened_gate((act, state): (u8, u8)) -> bool {
    act == ACT_GATE && state == WORK_LIT
}

/// The fel tier the island's animals are in (`mob::FelTier`), off each
/// work's `(act, state)`: 0 in act I, 1 once an act-II work opens, 2 once
/// every act-II work has been lit or THE SEVERED GATE is open (taking
/// deposits is not enough). Every work lights itself at its fallback hour,
/// so a shard nobody feeds still climbs.
///
/// **One function for both sides.** The sim scales the roster by it and
/// the client draws the same tier off the arc it was sent
/// (`render/beasts.rs`), so the animal that bites is the animal on screen.
pub fn fel_tier_of(works: impl Iterator<Item = (u8, u8)>) -> u8 {
    let mut act = 1;
    let mut act2 = false;
    let mut all_lit = true;
    let mut gate = false;
    for (a, state) in works {
        if state != WORK_SEALED {
            act = act.max(a);
        }
        if a == 2 {
            act2 = true;
            all_lit &= state == WORK_LIT;
        }
        gate |= opened_gate((a, state));
    }
    match act {
        _ if gate || (act2 && all_lit) => 2,
        0 | 1 => 0,
        _ => 1,
    }
}

/// Whether THE SEVERED GATE is open, off each work's `(act, state)`: a work
/// of [`ACT_GATE`] lit, never the finale after it. What a sealed vault waits
/// on (`worldcont::open`, `Occupant::Vault`).
///
/// **One function for both sides**, as [`fel_tier_of`] is: the sim refuses
/// a sealed vault by it and the client's prompt says SEALED by it
/// (`ClientCore::arc`), so a vault the prompt offers opens.
pub fn gate_open_of(mut works: impl Iterator<Item = (u8, u8)>) -> bool {
    works.any(opened_gate)
}

impl Works {
    /// [`gate_open_of`] on this island.
    pub fn gate_open(&self, wc: &WorksContent) -> bool {
        gate_open_of(self.acts(wc))
    }
}

/// Whether unlock code `u` is held. `NO_UNLOCK` always is.
#[inline]
pub fn holds(unlocks: u32, u: u8) -> bool {
    u == NO_UNLOCK || (u as usize <= MAX_UNLOCKS && unlocks & (1 << (u - 1)) != 0)
}

/// What `knob` runs at under `unlocks`, per cent: the largest effect any
/// held unlock gives it, 100 when none does.
pub fn knob_pct(wc: &WorksContent, unlocks: u32, knob: u8) -> u32 {
    let mut pct = 100u32;
    for e in wc.effects.iter().take(wc.n_effects as usize) {
        if e.knob == knob && e.unlock != NO_UNLOCK && holds(unlocks, e.unlock) {
            pct = pct.max(e.pct as u32);
        }
    }
    pct
}

/// The least fuel that relights `def`'s dry tank: a tenth of a full one.
/// A single unit would switch the ceiling on for a minute and earn the
/// rekindle deed each time, so the exchange's wide gate (and every other
/// ceiling) would cost one lowgrade. A tank still burning takes any amount.
pub fn rekindle_min(def: &WorkDef) -> u32 {
    (def.fuel_max / REKINDLE_DIV).max(1)
}

/// The burn rate at `players` online, per cent of full.
fn burn_pct(wc: &WorksContent, players: u32) -> u32 {
    let (quiet, busy) = (wc.quiet_players as u32, wc.busy_players as u32);
    let low = (wc.quiet_burn_pct as u32).min(100);
    if players <= quiet || busy <= quiet {
        return if players >= busy { 100 } else { low };
    }
    if players >= busy {
        return 100;
    }
    low + (100 - low) * (players - quiet) / (busy - quiet)
}

/// Open work `k`'s quota is met: it lights with a full tank, or starts the
/// countdown it has. `by` is who put the last of it in, 0 for nobody. The
/// caller refreshes the unlocks.
fn pay_off(def: &WorkDef, w: &mut Work, k: usize, tick: u64, by: u32, events: &mut EventQueue) {
    if def.is_finale() {
        w.state = WORK_COUNTDOWN;
        w.lit_at = def.fallback_at;
        events.push(EV_WORK, k as u32, WORK_EV_COUNTDOWN, by);
    } else if def.countdown > 0 {
        // Never later than the posted hour: paying early only ever brings
        // it sooner.
        w.state = WORK_COUNTDOWN;
        w.lit_at = tick
            .saturating_add(def.countdown)
            .min(def.fallback_at.max(tick));
        events.push(EV_WORK, k as u32, WORK_EV_COUNTDOWN, by);
    } else {
        w.state = WORK_LIT;
        w.lit_at = tick;
        w.fuel = def.fuel_max;
        w.burn_acc = 0;
        events.push(EV_WORK, k as u32, WORK_EV_LIT, by);
    }
}

/// Open, light and burn every work, once a period. `players` is how many
/// are online, for the quiet-shard burn.
pub fn sweep(
    wc: &WorksContent,
    works: &mut Works,
    tick: u64,
    players: u32,
    events: &mut EventQueue,
) {
    if wc.count == 0 || tick % WORKS_PERIOD_TICKS != WORKS_PHASE {
        return;
    }
    let pct = burn_pct(wc, players);
    for (k, (def, w)) in wc
        .defs
        .iter()
        .zip(works.w.iter_mut())
        .take(wc.count as usize)
        .enumerate()
    {
        let finale = def.is_finale();
        let over = finale && tick >= def.fallback_at;
        // A wipe posted after a finale had its hour: it wakes again for it.
        if finale && !over && w.lit_at != 0 && w.state != WORK_COUNTDOWN {
            *w = Work::default();
        }
        if w.state == WORK_SEALED && tick >= def.opens_at && !over {
            w.state = WORK_OPEN;
            events.push(EV_WORK, k as u32, WORK_EV_OPENED, 0);
        }
        // A quota lowered under what is already in is met with nobody left
        // to put the last of it in: no deposit can take, so none can light it.
        if w.state == WORK_OPEN && def.met(&w.got) {
            pay_off(def, w, k, tick, 0, events);
        }
        if finale {
            // Its hour can move under it: a restart loses the ticks it took.
            if w.state == WORK_COUNTDOWN {
                w.lit_at = def.fallback_at;
            }
            if w.state == WORK_OPEN && over {
                w.state = WORK_SEALED;
                w.lit_at = tick;
                events.push(EV_WORK, k as u32, WORK_EV_EMBERS, 0);
            }
        }
        // The fallback hour. A work with a countdown starts counting that
        // long before it, so it still lights on the posted hour.
        let unlit = w.state == WORK_SEALED || w.state == WORK_OPEN;
        if unlit && !finale && tick.saturating_add(def.countdown) >= def.fallback_at {
            if def.countdown == 0 {
                w.state = WORK_LIT;
                w.lit_at = tick;
                w.fuel = 0;
                events.push(EV_WORK, k as u32, WORK_EV_FALLBACK, 0);
            } else {
                w.state = WORK_COUNTDOWN;
                w.lit_at = def.fallback_at.max(tick);
                events.push(EV_WORK, k as u32, WORK_EV_COUNTDOWN, 0);
            }
        }
        if w.state == WORK_COUNTDOWN && tick >= w.lit_at {
            w.state = WORK_LIT;
            w.lit_at = tick;
            w.burn_acc = 0;
            // A finale only counts once it is fed.
            if finale || def.met(&w.got) {
                w.fuel = def.fuel_max;
                events.push(EV_WORK, k as u32, WORK_EV_LIT, 0);
            } else {
                w.fuel = 0;
                events.push(EV_WORK, k as u32, WORK_EV_FALLBACK, 0);
            }
        }
        if w.state == WORK_LIT && w.fuel > 0 && def.burn_per_hour > 0 {
            w.burn_acc = w
                .burn_acc
                .saturating_add(def.burn_per_hour.saturating_mul(pct));
            let unit = 100 * PERIODS_PER_HOUR;
            let burnt = w.burn_acc / unit;
            w.burn_acc %= unit;
            w.fuel = w.fuel.saturating_sub(burnt);
            if w.fuel == 0 {
                w.burn_acc = 0;
                events.push(EV_WORK, k as u32, WORK_EV_EMBERS, 0);
            }
        }
    }
    works.refresh(wc);
}

/// One arc verb from `p`. Refusals are events.
#[allow(clippy::too_many_arguments)]
pub fn act(
    wc: &WorksContent,
    works: &mut Works,
    haven: &Haven,
    tick: u64,
    p: &mut Player,
    op: u8,
    target: u8,
    arg: u8,
    events: &mut EventQueue,
) {
    let pid = p.id;
    let refuse = |events: &mut EventQueue, code: u32| {
        events.push(EV_ARC_REFUSED, pid, code, (op as u32) << 8 | target as u32);
    };
    let k = target as usize;
    let Some(def) = wc.get(k).copied() else {
        refuse(events, REFUSE_A_KIND);
        return;
    };
    if op > OP_MAX || p.dead || p.sleeping || p.wounded {
        refuse(events, REFUSE_A_KIND);
        return;
    }
    let px = p.body.qx as f32 * crate::movement::POS_XZ_Q;
    let pz = p.body.qz as f32 * crate::movement::POS_XZ_Q;
    let feet = p.body.qy as f32 * crate::movement::POS_Y_Q;
    if !crate::spot::within(haven, &def.spot, px, feet, pz, WORK_REACH_M) {
        refuse(events, REFUSE_A_REACH);
        return;
    }
    let w = &mut works.w[k];
    match op {
        OP_DEPOSIT => {
            match w.state {
                WORK_SEALED => return refuse(events, REFUSE_A_SEALED),
                WORK_LIT => return refuse(events, REFUSE_A_LIT),
                WORK_COUNTDOWN => return refuse(events, REFUSE_A_COUNTING),
                _ => {}
            }
            if arg != ARG_ALL && arg >= def.n_inputs {
                return refuse(events, REFUSE_A_KIND);
            }
            let mut points = 0u32;
            for (i, input) in def.inputs.iter().enumerate().take(def.n_inputs as usize) {
                if arg != ARG_ALL && arg as usize != i {
                    continue;
                }
                let left = input.need.saturating_sub(w.got[i]);
                let take = inv_count(&p.inv, input.item).min(left);
                if take == 0 {
                    continue;
                }
                inv_take(&mut p.inv, input.item, take);
                w.got[i] += take;
                events.push(EV_GAVE, p.id, (input.item as u32) << 16 | k as u32, take);
                points = points.saturating_add(share(take, input.need));
            }
            if points == 0 {
                return refuse(events, REFUSE_A_NOTHING);
            }
            w.credit(p.id, points);
            if def.met(&w.got) {
                pay_off(&def, w, k, tick, p.id, events);
                works.refresh(wc);
            }
        }
        OP_FUEL => {
            if w.state != WORK_LIT || def.fuel_max == 0 {
                return refuse(events, REFUSE_A_COLD);
            }
            let room = def.fuel_max.saturating_sub(w.fuel);
            if room == 0 {
                return refuse(events, REFUSE_A_FULL);
            }
            let take = inv_count(&p.inv, def.fuel).min(room);
            let dry = w.fuel == 0;
            if take == 0 || (dry && take < rekindle_min(&def)) {
                return refuse(events, REFUSE_A_NOTHING);
            }
            inv_take(&mut p.inv, def.fuel, take);
            events.push(EV_GAVE, p.id, (def.fuel as u32) << 16 | k as u32, take);
            w.fuel += take;
            // A full tank is worth a quarter of a quota's credit.
            let share = (take as u64 * 2_500 / def.fuel_max as u64).max(1);
            w.credit(p.id, share as u32);
            if dry {
                events.push(EV_WORK, k as u32, WORK_EV_REKINDLED, p.id);
                works.refresh(wc);
            }
        }
        _ => refuse(events, REFUSE_A_KIND),
    }
}

/// A convoy's carrier came in at work `k` (`convoy.rs`) with `load`: every
/// stack of it the quota still wants goes on the work, as a deposit does,
/// and the one that meets the quota starts its countdown (or lights it).
/// The credit is split among `escorts`, who saw it in, as if each had put
/// their part in themselves; with none it is nobody's. Only while the work
/// takes deposits.
pub fn deliver(
    wc: &WorksContent,
    works: &mut Works,
    k: usize,
    load: &[crate::gather::ItemStack],
    escorts: &[u32],
    tick: u64,
    events: &mut EventQueue,
) {
    let Some(def) = wc.get(k).copied() else {
        return;
    };
    let w = &mut works.w[k];
    if w.state != WORK_OPEN {
        return;
    }
    let mut points = 0u32;
    let hands = escorts.len() as u32;
    for (i, input) in def.inputs.iter().enumerate().take(def.n_inputs as usize) {
        let have: u32 = load
            .iter()
            .filter(|s| s.item == input.item)
            .map(|s| s.count as u32)
            .sum();
        let take = have.min(input.need.saturating_sub(w.got[i]));
        if take == 0 {
            continue;
        }
        w.got[i] += take;
        points = points.saturating_add(share(take, input.need));
        for (e, &id) in escorts.iter().enumerate() {
            // The odd units go to the first of them.
            let part = take / hands + u32::from((e as u32) < take % hands);
            if part > 0 {
                events.push(EV_GAVE, id, (input.item as u32) << 16 | k as u32, part);
            }
        }
    }
    if points == 0 {
        return;
    }
    for &id in escorts {
        w.credit(id, (points / hands).max(1));
    }
    if def.met(&w.got) {
        pay_off(&def, w, k, tick, 0, events);
        works.refresh(wc);
    }
}

/// What putting `take` toward a line of `need` is worth on the ledger, basis
/// points of the line, never nothing.
fn share(take: u32, need: u32) -> u32 {
    (take as u64 * 10_000 / need.max(1) as u64).max(1) as u32
}

/// `p` puts up to `max` of the coin they carry through the exchange at work
/// `target`: the work whose floor is the extraction unlock, lit, and within
/// reach. `max` is what the server says this wallet may still take out this
/// wipe — the sim knows no wallets (`persist.rs`), so the cap rides in the
/// command. What was taken is `EV_EXTRACTED`; refusals are events.
#[allow(clippy::too_many_arguments)]
pub fn extract(
    wc: &WorksContent,
    works: &Works,
    haven: &Haven,
    p: &mut Player,
    target: u8,
    max: u32,
    events: &mut EventQueue,
) {
    let pid = p.id;
    let refuse = |events: &mut EventQueue, code: u32| {
        events.push(
            EV_ARC_REFUSED,
            pid,
            code,
            (OP_EXTRACT as u32) << 8 | target as u32,
        );
    };
    let Some(def) = wc.get(target as usize).copied() else {
        return refuse(events, REFUSE_A_KIND);
    };
    if wc.extract_unlock == NO_UNLOCK
        || def.floor != wc.extract_unlock
        || p.dead
        || p.sleeping
        || p.wounded
    {
        return refuse(events, REFUSE_A_KIND);
    }
    let px = p.body.qx as f32 * crate::movement::POS_XZ_Q;
    let pz = p.body.qz as f32 * crate::movement::POS_XZ_Q;
    let feet = p.body.qy as f32 * crate::movement::POS_Y_Q;
    if !crate::spot::within(haven, &def.spot, px, feet, pz, WORK_REACH_M) {
        return refuse(events, REFUSE_A_REACH);
    }
    if !holds(works.unlocks, wc.extract_unlock) {
        return refuse(events, REFUSE_A_SHUT);
    }
    if max == 0 {
        return refuse(events, REFUSE_A_CAP);
    }
    let take = inv_count(&p.inv, wc.coin).min(max);
    if take == 0 {
        return refuse(events, REFUSE_A_NOTHING);
    }
    inv_take(&mut p.inv, wc.coin, take);
    events.push(EV_EXTRACTED, pid, target as u32, take);
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: u64 = 3600 * TICK_HZ as u64;

    /// The probe fixture's one work with a two-hour countdown and a
    /// ten-hour fallback.
    fn counting() -> WorksContent {
        let mut c = WorksContent::probe_fixture();
        c.defs[0].countdown = 2 * HOUR;
        c.defs[0].fallback_at = 10 * HOUR;
        c
    }

    /// Every sweep tick from `from` to `to`, inclusive.
    fn run(wc: &WorksContent, works: &mut Works, from: u64, to: u64, ev: &mut EventQueue) {
        let first = from - from % WORKS_PERIOD_TICKS + WORKS_PHASE;
        let mut t = first;
        while t <= to {
            if t >= from {
                sweep(wc, works, t, 1, ev);
            }
            t += WORKS_PERIOD_TICKS;
        }
    }

    fn whats(ev: &EventQueue) -> Vec<u32> {
        ev.entries()
            .iter()
            .filter(|e| e.code == EV_WORK)
            .map(|e| e.b)
            .collect()
    }

    #[test]
    fn an_unpaid_countdown_starts_early_and_opens_on_the_posted_hour() {
        let wc = counting();
        let mut works = Works::default();
        let mut ev = EventQueue::default();
        run(&wc, &mut works, 0, 8 * HOUR - 1, &mut ev);
        assert_eq!(works.w[0].state, WORK_OPEN);
        run(
            &wc,
            &mut works,
            8 * HOUR,
            8 * HOUR + WORKS_PERIOD_TICKS,
            &mut ev,
        );
        assert_eq!(works.w[0].state, WORK_COUNTDOWN);
        assert_eq!(works.w[0].lit_at, 10 * HOUR, "it lights on the posted hour");
        assert!(
            !holds(works.unlocks, wc.defs[0].floor),
            "counting holds nothing"
        );
        run(
            &wc,
            &mut works,
            8 * HOUR + WORKS_PERIOD_TICKS + 1,
            10 * HOUR + WORKS_PERIOD_TICKS,
            &mut ev,
        );
        assert_eq!(works.w[0].state, WORK_LIT);
        assert_eq!(works.w[0].fuel, 0, "unpaid: an empty tank");
        assert!(holds(works.unlocks, wc.defs[0].floor));
        assert_eq!(
            whats(&ev),
            [WORK_EV_OPENED, WORK_EV_COUNTDOWN, WORK_EV_FALLBACK]
        );
    }

    #[test]
    fn a_paid_countdown_lights_with_a_full_tank() {
        let wc = counting();
        let mut works = Works::default();
        let mut ev = EventQueue::default();
        let w = &mut works.w[0];
        w.state = WORK_COUNTDOWN;
        w.got[0] = 6;
        w.got[1] = 2;
        w.lit_at = HOUR;
        run(&wc, &mut works, 0, HOUR - 1, &mut ev);
        assert_eq!(
            works.w[0].state, WORK_COUNTDOWN,
            "the countdown is not cut short"
        );
        run(&wc, &mut works, HOUR, HOUR + WORKS_PERIOD_TICKS, &mut ev);
        assert_eq!(works.w[0].state, WORK_LIT);
        assert_eq!(works.w[0].fuel, wc.defs[0].fuel_max);
        assert_eq!(whats(&ev), [WORK_EV_LIT]);
    }

    #[test]
    fn no_countdown_lights_at_the_fallback_hour_as_before() {
        let wc = WorksContent::probe_fixture();
        let mut works = Works::default();
        let mut ev = EventQueue::default();
        run(&wc, &mut works, 0, HOUR + WORKS_PERIOD_TICKS, &mut ev);
        assert_eq!(works.w[0].state, WORK_LIT);
        assert_eq!(whats(&ev), [WORK_EV_OPENED, WORK_EV_FALLBACK]);
    }

    /// A Gate-shaped work written for a week, and a finale after it.
    fn week() -> WorksContent {
        let mut c = WorksContent::probe_fixture();
        c.count = 2;
        c.convoy_every = 2 * HOUR;
        c.defs[0].act = ACT_GATE;
        c.defs[0].opens_at = 48 * HOUR;
        c.defs[0].fallback_at = 96 * HOUR;
        c.defs[0].countdown = 6 * HOUR;
        c.defs[1] = c.defs[0];
        c.defs[1].act = ACT_FINALE;
        c.defs[1].opens_at = 144 * HOUR;
        c.defs[1].fallback_at = 168 * HOUR;
        c.defs[1].countdown = 24 * HOUR;
        c
    }

    #[test]
    fn fit_scales_hours_and_quotas_and_leaves_the_real_time_rates() {
        let base = week();
        let mut same = base;
        same.fit(168, 168);
        assert_eq!(same, base, "the written week is itself");

        let mut two = base;
        two.fit(168, 336);
        let d = &two.defs[0];
        assert_eq!(
            (d.opens_at, d.fallback_at, d.countdown),
            (96 * HOUR, 192 * HOUR, 12 * HOUR)
        );
        assert_eq!((d.inputs[0].need, d.inputs[1].need), (12, 4));
        assert_eq!(
            (d.fuel_max, d.burn_per_hour, two.convoy_every),
            (
                base.defs[0].fuel_max,
                base.defs[0].burn_per_hour,
                base.convoy_every
            )
        );
        assert_eq!(two.defs[1], base.defs[1], "the last day never stretches");

        let mut big = base;
        big.defs[0].inputs[0].need = 10_000_000;
        big.fit(168, 2160);
        assert_eq!(big.defs[0].inputs[0].need, NEED_MAX, "the wire's 24 bits");
    }

    #[test]
    fn a_shorter_wipe_keeps_every_work_inside_it() {
        for h in [1u32, 7, 29, 100, 167] {
            let mut c = week();
            c.fit(168, h);
            for (k, d) in c.defs.iter().take(2).enumerate() {
                assert!(d.opens_at + d.countdown <= d.fallback_at, "{h} h, work {k}");
                assert!(d.fallback_at <= h as u64 * HOUR, "{h} h, work {k}");
                assert!(d.inputs[..2].iter().all(|i| i.need >= 1), "{h} h, work {k}");
            }
        }
    }

    /// The finale of [`week`] alone, its wipe on `wipe`.
    fn finale(wipe: u64) -> WorksContent {
        let mut c = week();
        c.count = 1;
        c.defs[0] = c.defs[1];
        c.defs[0].fuel_max = 0;
        c.defs[0].burn_per_hour = 0;
        c.end_at(wipe);
        c
    }

    #[test]
    fn a_finale_ends_on_the_last_sweep_before_the_lead_with_its_window_kept() {
        for wipe in [168 * HOUR, 400 * HOUR + 1, 90 * HOUR + 299, 200 * HOUR - 77] {
            let mut c = week();
            c.end_at(wipe);
            let d = &c.defs[1];
            assert_eq!(d.fallback_at % WORKS_PERIOD_TICKS, WORKS_PHASE, "{wipe}");
            let lead = wipe - d.fallback_at;
            assert!(
                (LAST_LEAD_TICKS..LAST_LEAD_TICKS + WORKS_PERIOD_TICKS).contains(&lead),
                "{wipe}: {lead} ticks to see it go"
            );
            assert_eq!(
                (d.fallback_at - d.opens_at, d.countdown, d.ends),
                (24 * HOUR, 24 * HOUR, true)
            );
            assert_eq!(c.defs[0], week().defs[0], "no other work moves");
        }
        // A wipe nearer than its window: open at once, still on the hour.
        let c = finale(2 * HOUR);
        assert_eq!(c.defs[0].opens_at, 0);
        assert_eq!(c.defs[0].countdown, c.defs[0].fallback_at);
        assert_eq!(finale(0).defs[0].fallback_at, WORKS_PHASE);
    }

    /// Whenever it is fed, and by however much too much, it goes on the same
    /// tick; its credits and its fuel change nothing.
    #[test]
    fn a_fed_finale_goes_on_its_hour_whenever_it_was_fed() {
        let wc = finale(168 * HOUR);
        let d = wc.defs[0];
        let hour = d.fallback_at;
        for paid in [
            d.opens_at,
            d.opens_at + 5 * HOUR,
            hour - WORKS_PERIOD_TICKS,
            hour,
        ] {
            let mut works = Works::default();
            let mut ev = EventQueue::default();
            run(&wc, &mut works, d.opens_at, paid - 1, &mut ev);
            works.w[0].state = WORK_OPEN;
            works.w[0].got = [9, 9, 0, 0];
            run(&wc, &mut works, paid, hour - 1, &mut ev);
            assert_ne!(
                works.w[0].state, WORK_LIT,
                "fed at {paid}: not a tick early"
            );
            sweep(&wc, &mut works, hour, 1, &mut ev);
            assert_eq!((works.w[0].state, works.w[0].lit_at), (WORK_LIT, hour));
            assert_eq!(whats(&ev).last(), Some(&WORK_EV_LIT), "fed at {paid}");
            assert!(!works.gate_open(&wc), "it is no Gate");
            ev = EventQueue::default();
            run(&wc, &mut works, hour + 1, hour + 48 * HOUR, &mut ev);
            assert_eq!(works.w[0].state, WORK_LIT, "it goes once");
            assert!(whats(&ev).is_empty());
        }
    }

    #[test]
    fn a_finale_nobody_fed_goes_dark_once_and_stays_dark() {
        let wc = finale(168 * HOUR);
        let hour = wc.defs[0].fallback_at;
        let mut works = Works::default();
        let mut ev = EventQueue::default();
        run(&wc, &mut works, 0, hour - 1, &mut ev);
        assert_eq!(works.w[0].state, WORK_OPEN, "it never starts itself");
        works.w[0].got[0] = 5;
        run(&wc, &mut works, hour, hour + 48 * HOUR, &mut ev);
        assert_eq!((works.w[0].state, works.w[0].lit_at), (WORK_SEALED, hour));
        assert_eq!(whats(&ev), [WORK_EV_OPENED, WORK_EV_EMBERS]);

        // A world met past its hour never opens it at all.
        let mut late = Works::default();
        let mut ev = EventQueue::default();
        run(&wc, &mut late, hour + 1, hour + HOUR, &mut ev);
        assert_eq!(late, Works::default());
        assert!(whats(&ev).is_empty());

        // A wipe posted after it: it wakes again, with nothing in it.
        for state in [WORK_SEALED, WORK_LIT] {
            let mut again = works;
            again.w[0].state = state;
            let later = finale(400 * HOUR);
            let opens = later.defs[0].opens_at;
            let mut ev = EventQueue::default();
            run(
                &later,
                &mut again,
                300 * HOUR,
                opens + WORKS_PERIOD_TICKS,
                &mut ev,
            );
            assert_eq!(again.w[0].got, [0; MAX_WORK_INPUTS]);
            assert_eq!(whats(&ev), [WORK_EV_OPENED]);
        }
    }

    /// A restart loses the minutes it took: the hour comes nearer in ticks,
    /// and a finale already counting must follow it or miss the wipe.
    #[test]
    fn a_counting_finale_follows_its_hour() {
        let mut wc = finale(168 * HOUR);
        let mut works = Works::default();
        works.w[0].state = WORK_OPEN;
        works.w[0].got = [9, 9, 0, 0];
        let mut ev = EventQueue::default();
        run(&wc, &mut works, 150 * HOUR, 151 * HOUR, &mut ev);
        assert_eq!(works.w[0].lit_at, wc.defs[0].fallback_at);
        wc.end_at(167 * HOUR);
        let hour = wc.defs[0].fallback_at;
        run(&wc, &mut works, 151 * HOUR, hour, &mut ev);
        assert_eq!((works.w[0].state, works.w[0].lit_at), (WORK_LIT, hour));
    }

    #[test]
    fn an_open_work_already_paid_starts_on_the_next_sweep() {
        for countdown in [0, 2 * HOUR] {
            let mut wc = counting();
            wc.defs[0].countdown = countdown;
            let mut works = Works::default();
            works.w[0].state = WORK_OPEN;
            works.w[0].got = [9, 2, 0, 0];
            let mut ev = EventQueue::default();
            sweep(&wc, &mut works, HOUR + WORKS_PHASE, 1, &mut ev);
            let (state, fuel, what) = if countdown > 0 {
                (WORK_COUNTDOWN, 0, WORK_EV_COUNTDOWN)
            } else {
                (WORK_LIT, wc.defs[0].fuel_max, WORK_EV_LIT)
            };
            assert_eq!((works.w[0].state, works.w[0].fuel), (state, fuel));
            assert_eq!(works.w[0].lit_at, HOUR + WORKS_PHASE + countdown);
            assert_eq!(whats(&ev), [what]);
            assert_eq!(holds(works.unlocks, wc.defs[0].floor), countdown == 0);
        }
    }

    #[test]
    fn the_open_gate_begins_the_last_act_and_a_lit_finale_is_no_gate() {
        let act = |w: &[(u8, u8)]| act_of(w.iter().copied());
        assert_eq!(act(&[]), 1);
        assert_eq!(act(&[(2, WORK_SEALED), (3, WORK_SEALED)]), 1);
        assert_eq!(act(&[(2, WORK_LIT), (3, WORK_SEALED)]), 2);
        assert_eq!(act(&[(2, WORK_LIT), (3, WORK_COUNTDOWN)]), ACT_GATE);
        assert_eq!(act(&[(2, WORK_OPEN), (3, WORK_LIT)]), ACT_FINALE);
        let open = |w: &[(u8, u8)]| gate_open_of(w.iter().copied());
        assert!(open(&[(3, WORK_LIT), (4, WORK_SEALED)]));
        assert!(!open(&[(2, WORK_LIT), (3, WORK_OPEN), (4, WORK_LIT)]));
    }
}
