//! What a village keeps between its bodies (`society::Board`): the run its
//! crew goes on together, the person who came along, whose turn it is to
//! speak, and what each person did to the crew or for it. All of it is what
//! a clan would say over its voice channel; no body is told anything its
//! mates have not seen.
//!
//! **A run** is called by the founder. The guards and the runner meet at the
//! base, leave together once [`GO_WITH`] are there, keep together on the
//! way, loot the place, and walk home. A person who stands with them as they
//! gather is asked along, and has the team's empty place, and a share of
//! what the run brought in, until it is over.
//!
//! **What is remembered** is counts and times against a hash of who they
//! are: never a name, never a word they said. It goes with the world it
//! happened in.

use super::voices::{
    GLOBAL_REST_TICKS, GREET_AGAIN_TICKS, LOCAL_REST_TICKS, TAUNT_REST_TICKS, THANKS_AGAIN_TICKS,
    WARN_AGAIN_TICKS,
};
use crate::agent::society::MAX_CREWS;
use client_core::core::ClientCore;
use protocol::TEAM_MAX;
use serde_json::{json, Value};
use sim_core::limits::TICK_HZ;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};

const MINUTE: u32 = 60 * TICK_HZ;
/// A crew goes out together this often.
pub const RUN_EVERY_TICKS: u32 = 45 * MINUTE;
/// A run is given up on after this long, whatever became of it.
pub const RUN_TICKS: u32 = 20 * MINUTE;
/// Whoever is this near the meeting place has come.
pub const RALLY_M: f32 = 15.0;
/// They leave with this many, no sooner than `RALLY_LEAST_TICKS`; after
/// `RALLY_TICKS`, with [`GO_LEAST`], a guest counted; and after
/// `RALLY_OFF_TICKS` not at all.
pub const GO_WITH: usize = 3;
pub const GO_LEAST: usize = 2;
pub const RALLY_LEAST_TICKS: u32 = 30 * TICK_HZ;
pub const RALLY_TICKS: u32 = 2 * MINUTE;
pub const RALLY_OFF_TICKS: u32 = 4 * MINUTE;
/// A person asked has this long to say yes, and after it the crew waits this
/// long for the founder's invite to reach them, and longest this for them.
pub const ANSWER_TICKS: u32 = 30 * TICK_HZ;
pub const INVITE_WAIT_TICKS: u32 = 20 * TICK_HZ;
pub const GUEST_WAIT_TICKS: u32 = 60 * TICK_HZ;
/// A leg of it longer than this is cut short.
const LEG_TICKS: u32 = 9 * MINUTE;
/// Time at the place, once somebody is there.
const THERE_TICKS: u32 = 3 * MINUTE;
/// There, or home again.
pub const THERE_M: f32 = 25.0;
/// Whoever is this much nearer the end of the leg than the last of them
/// stands and waits; for nobody farther off than the second.
const LAG_M: f32 = 25.0;
const LOST_M: f32 = 150.0;
/// A body not heard from in this long is not with them.
const FRESH_TICKS: u32 = 4 * TICK_HZ;
const GONE_TICKS: u32 = 60 * TICK_HZ;
/// Whoever was along is let be this long once it is over, armed or not: they
/// are stood at the door with what they carried.
pub const HOME_FREE_TICKS: u32 = 5 * MINUTE;
/// One run a person in this long.
pub const GUEST_AGAIN_TICKS: u32 = 60 * MINUTE;
/// Places kept count of (`loot::places`).
const PLACES: usize = 64;
/// People kept count of.
pub const PEOPLE_MAX: usize = 64;
/// Two blows this close together are one fight.
const STRUCK_TICKS: u32 = 10 * TICK_HZ;
/// What a save says it is.
const FORMAT: &str = "gates-village-1";
/// A shard's clock this far behind the last word of it is another world's.
const REWOUND_TICKS: u32 = 60 * MINUTE;

fn since(at: u32, tick: u32) -> u32 {
    let d = tick.wrapping_sub(at);
    // Two bodies' clocks are a tick or two apart.
    if d < 1 << 31 {
        d
    } else {
        0
    }
}

fn lately(at: Option<u32>, tick: u32, within: u32) -> bool {
    at.is_some_and(|at| since(at, tick) < within)
}

fn apart(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// Who a person is, for the count kept of them: their wallet, their name if
/// they have only that, else the id they wear this session ([`NAMELESS`]).
pub fn who(core: &ClientCore, id: u32) -> u64 {
    let hash = |kind: u8, bytes: &[u8]| {
        let seed = 0xcbf2_9ce4_8422_2325 ^ u64::from(kind);
        let h = bytes.iter().fold(seed, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        (h & !NAMELESS).max(1)
    };
    match core.tag(id) {
        Some(t) if !t.address.is_guest() => hash(1, &t.address.0),
        Some(t) if !t.name.is_empty() => hash(2, t.name.as_str().as_bytes()),
        _ => hash(3, &id.to_le_bytes()) | NAMELESS,
    }
}

/// The bit of [`who`] that says it is somebody for this session only.
const NAMELESS: u64 = 1 << 63;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Leg {
    #[default]
    Over,
    /// Meeting at the base.
    Rally,
    Out,
    /// Looting the place.
    There,
    Back,
}

const LEGS: [Leg; 5] = [Leg::Over, Leg::Rally, Leg::Out, Leg::There, Leg::Back];

/// Where a run has got to, in one word, so that two bodies who move it on at
/// once move it the same way once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct State {
    leg: Leg,
    /// The leg it is on began.
    began: u32,
    /// Who set out, and who is done looting there: a bit a member.
    going: u8,
    spent: u8,
    /// Whoever was asked said no.
    refused: bool,
}

const _: () = assert!(TEAM_MAX <= 8);

impl State {
    fn pack(self) -> u64 {
        u64::from(self.began)
            | (self.leg as u64) << 32
            | u64::from(self.going) << 40
            | u64::from(self.spent) << 48
            | u64::from(self.refused) << 56
    }

    fn unpack(w: u64) -> State {
        State {
            leg: LEGS[(w >> 32) as usize % 8 % LEGS.len()],
            began: w as u32,
            going: (w >> 40) as u8,
            spent: (w >> 48) as u8,
            refused: w >> 56 != 0,
        }
    }

    fn turn(self, leg: Leg, tick: u32) -> State {
        State {
            leg,
            began: tick,
            ..self
        }
    }
}

/// The person along.
#[derive(Clone, Copy, Debug)]
pub struct Guest {
    pub id: u32,
    pub key: u64,
    /// When they said yes.
    pub since: u32,
    /// They have not turned on the crew.
    pub trusted: bool,
    at: [f32; 2],
    heard: u32,
}

/// Where a run goes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bound {
    /// Its index among `loot::places`.
    pub place: u16,
    pub at: [f32; 2],
}

/// A crew's run, as it stands now.
#[derive(Clone, Copy, Debug, Default)]
pub struct Run {
    /// When it was called: which run this is.
    pub called: Option<u32>,
    pub to: Bound,
    pub home: [f32; 2],
    state: State,
    /// Where each of them is, and when it said so.
    seats: [([f32; 2], Option<u32>); TEAM_MAX],
    asked: Option<(u32, u32)>,
    guest: Option<Guest>,
}

fn bit(me: u8) -> u8 {
    1 << (me % 8)
}

impl Run {
    pub fn leg(&self) -> Leg {
        self.state.leg
    }

    pub fn on(&self) -> bool {
        self.leg() != Leg::Over
    }

    /// Whoever came along on it, or is about to; still named once it is
    /// over, for the founder to see off the team.
    pub fn guest(&self) -> Option<Guest> {
        self.guest
    }

    /// The guest nobody of the village is to go for: along on it, or home
    /// from it lately, and no trouble.
    fn spared(&self, tick: u32) -> Option<u32> {
        let free = self.on() || since(self.state.began, tick) < HOME_FREE_TICKS;
        self.guest.filter(|g| free && g.trusted).map(|g| g.id)
    }

    pub fn going(&self, me: u8) -> bool {
        self.on() && self.state.going & bit(me) != 0
    }

    pub fn spent(&self, me: u8) -> bool {
        self.state.spent & bit(me) != 0
    }

    /// Body `me`'s place among those who set out, and how many they were.
    pub fn turn(&self, me: u8) -> (usize, usize) {
        let before = self.state.going & (bit(me) - 1);
        (
            before.count_ones() as usize,
            self.state.going.count_ones().max(1) as usize,
        )
    }

    /// Crewmates come to the meeting place, or out on the run.
    pub fn count(&self, tick: u32) -> usize {
        self.with(tick, FRESH_TICKS).count()
    }

    /// Who is with it now, and where.
    fn with(&self, tick: u32, within: u32) -> impl Iterator<Item = (u8, [f32; 2])> + '_ {
        (0u8..)
            .zip(self.seats)
            .filter(move |&(me, (at, heard))| {
                lately(heard, tick, within)
                    && if self.leg() == Leg::Rally {
                        apart(at, self.home) <= RALLY_M
                    } else {
                        self.going(me)
                    }
            })
            .map(|(me, (at, _))| (me, at))
    }

    /// Whether anybody may still be asked, or taken at their own asking.
    fn open(&self) -> bool {
        self.leg() == Leg::Rally && self.guest.is_none()
    }

    /// Whether what `id` says now answers a question.
    pub fn answering(&self, id: u32, tick: u32) -> bool {
        self.open()
            && self
                .asked
                .is_some_and(|(who, at)| who == id && since(at, tick) < ANSWER_TICKS)
    }

    /// The end of the leg it is on.
    fn end(&self) -> [f32; 2] {
        match self.leg() {
            Leg::Out | Leg::There => self.to.at,
            _ => self.home,
        }
    }

    /// Where the last of them is, when body `me` is too far ahead of them.
    pub fn wait_for(&self, me: u8, tick: u32) -> Option<[f32; 2]> {
        if !matches!(self.leg(), Leg::Out | Leg::Back) {
            return None;
        }
        let mine = self.seats[usize::from(me)].0;
        let end = self.end();
        let guest = self
            .guest
            .filter(|g| g.trusted && since(g.heard, tick) < 2 * FRESH_TICKS)
            .map(|g| g.at);
        self.with(tick, FRESH_TICKS)
            .map(|(_, at)| at)
            .chain(guest)
            .filter(|&at| apart(at, mine) <= LOST_M)
            .filter(|&at| apart(at, end) - apart(mine, end) > LAG_M)
            .max_by(|&a, &b| apart(a, end).total_cmp(&apart(b, end)))
    }

    /// The state it is in by `tick`.
    fn next(&self, tick: u32) -> State {
        let s = self.state;
        let Some(called) = self.called.filter(|_| self.on()) else {
            return s;
        };
        if since(called, tick) >= RUN_TICKS + RALLY_OFF_TICKS {
            return s.turn(Leg::Over, tick);
        }
        let spent = since(s.began, tick);
        let gone = self.with(tick, GONE_TICKS).next().is_none();
        match s.leg {
            Leg::Rally => {
                let here = self.count(tick);
                // Whoever is coming along makes up the number, not the start.
                let guest = self.guest.filter(|g| {
                    g.trusted
                        && since(g.heard, tick) < FRESH_TICKS
                        && apart(g.at, self.home) <= RALLY_M
                });
                let with = here + usize::from(here > 0 && guest.is_some());
                let enough = (here >= GO_WITH && spent >= RALLY_LEAST_TICKS)
                    || (with >= GO_LEAST && spent >= RALLY_TICKS);
                let asking = self.guest.is_none()
                    && !s.refused
                    && self
                        .asked
                        .is_some_and(|(_, at)| since(at, tick) < ANSWER_TICKS);
                let waiting = self.guest.is_some_and(|g| {
                    let said = since(g.since, tick);
                    g.trusted
                        && (said < INVITE_WAIT_TICKS
                            || (guest.is_none() && said < GUEST_WAIT_TICKS))
                });
                if enough && !asking && !waiting {
                    let going = self
                        .with(tick, FRESH_TICKS)
                        .fold(0, |mask, (me, _)| mask | bit(me));
                    State {
                        going,
                        ..s.turn(Leg::Out, tick)
                    }
                } else if spent >= RALLY_OFF_TICKS {
                    s.turn(Leg::Over, tick)
                } else {
                    s
                }
            }
            Leg::Out => {
                let to = self.to.at;
                let mut near = self.with(tick, FRESH_TICKS);
                if near.any(|(_, at)| apart(at, to) <= THERE_M) {
                    s.turn(Leg::There, tick)
                } else if gone {
                    s.turn(Leg::Over, tick)
                } else if spent >= LEG_TICKS {
                    s.turn(Leg::Back, tick)
                } else {
                    s
                }
            }
            Leg::There if gone => s.turn(Leg::Over, tick),
            Leg::There => {
                let done = self.with(tick, GONE_TICKS).all(|(me, _)| self.spent(me));
                if done || spent >= THERE_TICKS {
                    s.turn(Leg::Back, tick)
                } else {
                    s
                }
            }
            Leg::Back if gone || spent >= LEG_TICKS => s.turn(Leg::Over, tick),
            Leg::Back | Leg::Over => s,
        }
    }
}

/// A run's words on the board. Each member writes where it is, the founder
/// where it goes, and whoever sees it is time moves `state` on.
#[derive(Debug)]
struct RunWords {
    state: AtomicU64,
    called: AtomicU32,
    place: AtomicU32,
    to: AtomicU64,
    home: AtomicU64,
    seats: [(AtomicU64, AtomicU32); TEAM_MAX],
    /// Who was asked along (the high half) and when; the same for who said
    /// yes.
    asked: AtomicU64,
    guest: AtomicU64,
    guest_key: AtomicU64,
    guest_at: AtomicU64,
    guest_heard: AtomicU32,
    /// The last two places it went to, one past each.
    been: AtomicU32,
    /// When one of the crew last spoke.
    spoke: AtomicU32,
}

/// A tick as a word that is zero for never.
fn stamp(tick: u32) -> u32 {
    tick.max(1)
}

fn when(w: &AtomicU32) -> Option<u32> {
    Some(w.load(SeqCst)).filter(|&t| t != 0)
}

fn both(id: u32, tick: u32) -> u64 {
    u64::from(id) << 32 | u64::from(tick)
}

fn halves(w: &AtomicU64) -> Option<(u32, u32)> {
    let w = w.load(SeqCst);
    (w != 0).then_some(((w >> 32) as u32, w as u32))
}

fn spot(at: [f32; 2]) -> u64 {
    both(at[0].to_bits(), at[1].to_bits())
}

fn unspot(w: &AtomicU64) -> [f32; 2] {
    let w = w.load(SeqCst);
    [f32::from_bits((w >> 32) as u32), f32::from_bits(w as u32)]
}

/// Take a turn kept in `w`: true for the one body that finds it free.
fn take(w: &AtomicU32, tick: u32, rest: u32) -> bool {
    let last = w.load(SeqCst);
    let free = last == 0 || since(last, tick) >= rest;
    free && w
        .compare_exchange(last, stamp(tick), SeqCst, SeqCst)
        .is_ok()
}

impl RunWords {
    const fn new() -> Self {
        Self {
            state: AtomicU64::new(0),
            called: AtomicU32::new(0),
            place: AtomicU32::new(0),
            to: AtomicU64::new(0),
            home: AtomicU64::new(0),
            seats: [const { (AtomicU64::new(0), AtomicU32::new(0)) }; TEAM_MAX],
            asked: AtomicU64::new(0),
            guest: AtomicU64::new(0),
            guest_key: AtomicU64::new(0),
            guest_at: AtomicU64::new(0),
            guest_heard: AtomicU32::new(0),
            been: AtomicU32::new(0),
            spoke: AtomicU32::new(0),
        }
    }

    fn clear(&self) {
        self.state.store(0, SeqCst);
        self.called.store(0, SeqCst);
        self.asked.store(0, SeqCst);
        self.guest.store(0, SeqCst);
        self.been.store(0, SeqCst);
        self.spoke.store(0, SeqCst);
        for (_, heard) in &self.seats {
            heard.store(0, SeqCst);
        }
    }

    fn change(&self, f: impl Fn(State) -> State) {
        let _ = self
            .state
            .fetch_update(SeqCst, SeqCst, |w| Some(f(State::unpack(w)).pack()));
    }
}

/// What is remembered of a person.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Known {
    /// Fights they started with the crew, or with its walls, and times they
    /// did it a good turn.
    pub struck: u8,
    pub helped: u8,
    greeted: Option<u32>,
    warned: Option<u32>,
    ran: Option<u32>,
}

#[derive(Debug)]
struct Row {
    /// 0 for a free one.
    key: AtomicU64,
    last: AtomicU32,
    struck: AtomicU32,
    helped: AtomicU32,
    struck_at: AtomicU32,
    greeted: AtomicU32,
    warned: AtomicU32,
    thanked: AtomicU32,
    ran: AtomicU32,
}

impl Row {
    const fn new() -> Self {
        Self {
            key: AtomicU64::new(0),
            last: AtomicU32::new(0),
            struck: AtomicU32::new(0),
            helped: AtomicU32::new(0),
            struck_at: AtomicU32::new(0),
            greeted: AtomicU32::new(0),
            warned: AtomicU32::new(0),
            thanked: AtomicU32::new(0),
            ran: AtomicU32::new(0),
        }
    }

    /// All but whose it is, in the order they are saved.
    fn words(&self) -> [&AtomicU32; 8] {
        [
            &self.last,
            &self.struck,
            &self.helped,
            &self.struck_at,
            &self.greeted,
            &self.warned,
            &self.thanked,
            &self.ran,
        ]
    }

    fn clear(&self) {
        for w in self.words() {
            w.store(0, SeqCst);
        }
    }
}

/// The village's own notes, beside the rest of its board and lock-free like
/// it: words, and whoever changes one first has changed it.
#[derive(Debug)]
pub struct Notes {
    /// The island they are of and its clock, as last heard.
    seed: AtomicU64,
    clock: AtomicU32,
    crews: [RunWords; MAX_CREWS],
    /// When it last spoke to the island, answered a rival, and told of THE
    /// GATE (the hour it opens).
    told: AtomicU32,
    taunted: AtomicU32,
    gate: AtomicU32,
    /// When one of them last came from a loot run at each place.
    looted: [AtomicU32; PLACES],
    people: [Row; PEOPLE_MAX],
}

impl Default for Notes {
    fn default() -> Self {
        Self::new()
    }
}

impl Notes {
    pub const fn new() -> Self {
        Self {
            seed: AtomicU64::new(0),
            clock: AtomicU32::new(0),
            crews: [const { RunWords::new() }; MAX_CREWS],
            told: AtomicU32::new(0),
            taunted: AtomicU32::new(0),
            gate: AtomicU32::new(0),
            looted: [const { AtomicU32::new(0) }; PLACES],
            people: [const { Row::new() }; PEOPLE_MAX],
        }
    }

    fn crew(&self, crew: u8) -> &RunWords {
        &self.crews[usize::from(crew) % MAX_CREWS]
    }

    /// The clock and the island one of its bodies is on: another island, or
    /// the same one wiped, and all of this is forgotten.
    pub fn world(&self, seed: u64, tick: u32) {
        let last = self.clock.load(SeqCst);
        let was = self.seed.swap(seed, SeqCst);
        let rewound = last.saturating_sub(tick) >= REWOUND_TICKS;
        if was == seed && !rewound {
            self.clock.fetch_max(tick, SeqCst);
            return;
        }
        // Whoever sets the clock back does the forgetting.
        if self
            .clock
            .compare_exchange(last, stamp(tick), SeqCst, SeqCst)
            .is_err()
        {
            return;
        }
        for c in &self.crews {
            c.clear();
        }
        for w in [&self.told, &self.taunted, &self.gate]
            .into_iter()
            .chain(&self.looted)
        {
            w.store(0, SeqCst);
        }
        for r in &self.people {
            r.key.store(0, SeqCst);
            r.clear();
        }
    }

    // --- the run ---

    pub fn run(&self, crew: u8) -> Run {
        let w = self.crew(crew);
        let state = State::unpack(w.state.load(SeqCst));
        let guest = halves(&w.guest).map(|(id, since)| {
            let key = w.guest_key.load(SeqCst);
            Guest {
                id,
                key,
                since,
                trusted: self.recall(key).is_none_or(|k| k.struck == 0),
                at: unspot(&w.guest_at),
                heard: w.guest_heard.load(SeqCst),
            }
        });
        let mut seats = [([0.0; 2], None); TEAM_MAX];
        for (s, (at, heard)) in seats.iter_mut().zip(&w.seats) {
            *s = (unspot(at), when(heard));
        }
        Run {
            called: when(&w.called),
            to: Bound {
                place: w.place.load(SeqCst) as u16,
                at: unspot(&w.to),
            },
            home: unspot(&w.home),
            state,
            seats,
            asked: halves(&w.asked),
            guest,
        }
    }

    /// Whether the founder may call one now. The first is a whole
    /// [`RUN_EVERY_TICKS`] after it first asks: a crew has a base to see to.
    pub fn may_call(&self, crew: u8, tick: u32) -> bool {
        let run = self.run(crew);
        let Some(last) = run.called else {
            self.crew(crew).called.store(stamp(tick), SeqCst);
            return false;
        };
        !run.on() && since(last, tick) >= RUN_EVERY_TICKS
    }

    /// Whether crew `crew` has been to `place` on one of its last two runs.
    pub fn been(&self, crew: u8, place: u16) -> bool {
        let been = self.crew(crew).been.load(SeqCst);
        let place = place.wrapping_add(1);
        been as u16 == place || (been >> 16) as u16 == place
    }

    /// Whether one of the village went through `place` less than `within` ago.
    pub fn looted(&self, place: u16, tick: u32, within: u32) -> bool {
        let w = self.looted.get(usize::from(place));
        lately(w.and_then(when), tick, within)
    }

    pub fn loot(&self, place: u16, tick: u32) {
        if let Some(w) = self.looted.get(usize::from(place)) {
            w.store(stamp(tick), SeqCst);
        }
    }

    pub fn call(&self, crew: u8, to: Bound, home: [f32; 2], tick: u32) {
        let w = self.crew(crew);
        let been = w.been.load(SeqCst);
        w.been
            .store(been << 16 | u32::from(to.place.wrapping_add(1)), SeqCst);
        w.place.store(u32::from(to.place), SeqCst);
        w.to.store(spot(to.at), SeqCst);
        w.home.store(spot(home), SeqCst);
        w.asked.store(0, SeqCst);
        w.guest.store(0, SeqCst);
        w.called.store(stamp(tick), SeqCst);
        w.state
            .store(State::default().turn(Leg::Rally, tick).pack(), SeqCst);
    }

    /// Where body `me` is, once a second while it is on the run, and where
    /// it has the person along. Moves the run on; anybody's call does.
    pub fn beat(
        &self,
        crew: u8,
        me: Option<(u8, [f32; 2])>,
        guest: Option<[f32; 2]>,
        tick: u32,
    ) -> Run {
        let w = self.crew(crew);
        if let Some((me, at)) = me {
            let seat = &w.seats[usize::from(me)];
            seat.0.store(spot(at), SeqCst);
            seat.1.store(stamp(tick), SeqCst);
        }
        if let Some(at) = guest {
            w.guest_at.store(spot(at), SeqCst);
            w.guest_heard.store(stamp(tick), SeqCst);
        }
        let run = self.run(crew);
        let next = run.next(tick);
        if next == run.state {
            return run;
        }
        let first = w
            .state
            .compare_exchange(run.state.pack(), next.pack(), SeqCst, SeqCst)
            .is_ok();
        if let Some(g) = run.guest.filter(|_| first && next.leg == Leg::Out) {
            self.person(g.key, tick).ran.store(stamp(tick), SeqCst);
        }
        self.run(crew)
    }

    /// Body `me` has all it can carry from the place.
    pub fn spent(&self, crew: u8, me: u8) {
        self.crew(crew).change(|s| State {
            spent: s.spent | bit(me),
            ..s
        });
    }

    /// Body `me` is off the run: home, or dead.
    pub fn off(&self, crew: u8, me: u8, tick: u32) {
        let w = self.crew(crew);
        w.seats[usize::from(me)].1.store(0, SeqCst);
        w.change(|s| State {
            going: s.going & !bit(me),
            ..s
        });
        self.beat(crew, None, None, tick);
    }

    /// Whether `key` is welcome on a run at all.
    pub fn welcome(&self, key: u64, tick: u32) -> bool {
        self.recall(key)
            .is_none_or(|k| k.struck == 0 && !lately(k.ran, tick, GUEST_AGAIN_TICKS))
    }

    /// Ask them along, if that is still to be done: once a run, one person
    /// at a time, and by one of the crew.
    pub fn ask(&self, crew: u8, id: u32, key: u64, tick: u32) -> bool {
        let run = self.run(crew);
        let asked = run.asked;
        let free = asked.is_none_or(|(who, at)| {
            who != id && (run.state.refused || since(at, tick) >= ANSWER_TICKS)
        });
        if !run.open() || !free || !self.welcome(key, tick) {
            return false;
        }
        let w = self.crew(crew);
        let first = w
            .asked
            .compare_exchange(
                asked.map_or(0, |(who, at)| both(who, at)),
                both(id, tick),
                SeqCst,
                SeqCst,
            )
            .is_ok();
        if first {
            w.change(|s| State {
                refused: false,
                ..s
            });
        }
        first
    }

    /// `id`, standing by, said yes, or asked to come. True when they are in,
    /// for whoever heard it first.
    pub fn yes(&self, crew: u8, id: u32, key: u64, at: [f32; 2], tick: u32) -> bool {
        if !self.run(crew).open() || !self.welcome(key, tick) {
            return false;
        }
        let w = self.crew(crew);
        // The crew all hear the one yes, so these are the same words.
        w.guest_key.store(key, SeqCst);
        w.guest_at.store(spot(at), SeqCst);
        w.guest_heard.store(stamp(tick), SeqCst);
        w.guest
            .compare_exchange(0, both(id, tick), SeqCst, SeqCst)
            .is_ok()
    }

    pub fn no(&self, crew: u8, id: u32, tick: u32) {
        if self.run(crew).answering(id, tick) {
            self.crew(crew).change(|s| State { refused: true, ..s });
        }
    }

    /// Every crew's guest its guards let be.
    pub fn guests(&self, tick: u32) -> impl Iterator<Item = u32> + '_ {
        (0..MAX_CREWS).filter_map(move |c| self.run(c as u8).spared(tick))
    }

    // --- who may speak ---

    /// The crew's turn to say something nobody asked for. Taken by asking.
    pub fn speak(&self, crew: u8, tick: u32) -> bool {
        take(&self.crew(crew).spoke, tick, LOCAL_REST_TICKS)
    }

    /// One of the crew has spoken: an answer waits for no turn.
    pub fn spoken(&self, crew: u8, tick: u32) {
        self.crew(crew).spoke.store(stamp(tick), SeqCst);
    }

    /// The village's turn to tell the island something. Taken by asking.
    pub fn tell(&self, tick: u32) -> bool {
        take(&self.told, tick, GLOBAL_REST_TICKS)
    }

    /// One of them has, answering somebody.
    pub fn telling(&self, tick: u32) {
        self.told.store(stamp(tick), SeqCst);
    }

    /// The village's turn to tell the island THE GATE opens at `at`.
    pub fn tell_gate(&self, at: u32, tick: u32) -> bool {
        if self.gate.load(SeqCst) == stamp(at) || !self.tell(tick) {
            return false;
        }
        self.gate.store(stamp(at), SeqCst);
        true
    }

    /// ...and to answer another village.
    pub fn taunt(&self, tick: u32) -> bool {
        !lately(when(&self.taunted), tick, TAUNT_REST_TICKS)
            && self.tell(tick)
            && take(&self.taunted, tick, TAUNT_REST_TICKS)
    }

    // --- who they are ---

    pub fn recall(&self, key: u64) -> Option<Known> {
        let r = self
            .people
            .iter()
            .find(|r| key != 0 && r.key.load(SeqCst) == key)?;
        let n = |w: &AtomicU32| w.load(SeqCst).min(255) as u8;
        Some(Known {
            struck: n(&r.struck),
            helped: n(&r.helped),
            greeted: when(&r.greeted),
            warned: when(&r.warned),
            ran: when(&r.ran),
        })
    }

    /// The row for `key`. A full book forgets whoever it has heard of least
    /// lately, the ones who struck the crew last of all.
    fn person(&self, key: u64, tick: u32) -> &Row {
        let of = |key: u64| self.people.iter().position(|r| r.key.load(SeqCst) == key);
        let i = loop {
            if let Some(i) = of(key) {
                break i;
            }
            let (i, old) = of(0).map(|i| (i, 0)).unwrap_or_else(|| {
                (0..PEOPLE_MAX)
                    .max_by_key(|&i| {
                        let r = &self.people[i];
                        let quiet = r.struck.load(SeqCst) == 0;
                        (quiet, since(r.last.load(SeqCst), tick))
                    })
                    .map_or((0, 0), |i| (i, self.people[i].key.load(SeqCst)))
            });
            // Taken by a crewmate meanwhile, maybe for the same person: look
            // again.
            if self.people[i]
                .key
                .compare_exchange(old, key, SeqCst, SeqCst)
                .is_ok()
            {
                self.people[i].clear();
                break i;
            }
        };
        self.people[i].last.store(stamp(tick), SeqCst);
        &self.people[i]
    }

    /// They struck one of the crew, or its base: off any run, for good.
    pub fn struck(&self, key: u64, tick: u32) {
        let r = self.person(key, tick);
        if take(&r.struck_at, tick, STRUCK_TICKS) {
            r.struck.fetch_add(1, SeqCst);
        } else {
            r.struck_at.store(stamp(tick), SeqCst);
        }
    }

    /// They did the crew a good turn. True when it is to be thanked for.
    pub fn helped(&self, key: u64, tick: u32) -> bool {
        let r = self.person(key, tick);
        let first = take(&r.thanked, tick, THANKS_AGAIN_TICKS);
        if first {
            r.helped.fetch_add(1, SeqCst);
        }
        first
    }

    /// Whether they have had their hello.
    pub fn greeted(&self, key: u64, tick: u32) -> bool {
        self.recall(key)
            .is_some_and(|k| lately(k.greeted, tick, GREET_AGAIN_TICKS))
    }

    pub fn greet(&self, key: u64, tick: u32) {
        self.person(key, tick).greeted.store(stamp(tick), SeqCst);
    }

    /// Ticks since they were last warned off, if that still stands.
    pub fn warned(&self, key: u64, tick: u32) -> Option<u32> {
        self.recall(key)?
            .warned
            .map(|at| since(at, tick))
            .filter(|&d| d < WARN_AGAIN_TICKS)
    }

    /// The warning is this body's to give.
    pub fn warn(&self, key: u64, tick: u32) -> bool {
        take(&self.person(key, tick).warned, tick, WARN_AGAIN_TICKS)
    }

    // --- kept past a restart ---

    /// Everybody remembered, and of which island and when. Not those known
    /// only by a session's id: it is somebody else's in the next.
    pub fn save_json(&self) -> Value {
        let people: Vec<_> = self
            .people
            .iter()
            .map(|r| (r.key.load(SeqCst), r))
            .filter(|&(key, _)| key != 0 && key & NAMELESS == 0)
            .map(|(key, r)| json!([key, r.words().map(|w| w.load(SeqCst))]))
            .collect();
        json!({
            "format": FORMAT,
            "seed": self.seed.load(SeqCst),
            "clock": self.clock.load(SeqCst),
            "people": people,
        })
    }

    /// Notes as [`Self::save_json`] left them. [`Self::world`] forgets them
    /// again if the island was wiped since.
    pub fn from_save(v: &Value) -> Result<Notes, String> {
        type Saved = (u64, [u32; 8]);
        if v["format"] != FORMAT {
            return Err(format!("not {FORMAT}"));
        }
        let word = |k: &str| v[k].as_u64().ok_or_else(|| format!("no {k}"));
        let (seed, clock) = (word("seed")?, word("clock")?);
        let people: Vec<Saved> =
            serde_json::from_value(v["people"].clone()).map_err(|e| e.to_string())?;
        let notes = Notes::new();
        notes.seed.store(seed, SeqCst);
        let clock = u32::try_from(clock).map_err(|e| e.to_string())?;
        notes.clock.store(clock, SeqCst);
        for (row, (key, words)) in notes.people.iter().zip(people) {
            row.key.store(key, SeqCst);
            for (w, was) in row.words().into_iter().zip(words) {
                w.store(was, SeqCst);
            }
        }
        Ok(notes)
    }
}

/// The share of what a run added to a pack that goes to whoever came along:
/// half of its fullest stack's item, a count before a lone thing. `before`
/// and `now` are the pack as `(item, count)`, `max` an item's stack.
pub fn share(
    before: &[(u16, u16)],
    now: &[(u16, u16)],
    max: impl Fn(u16) -> u16,
) -> Option<(u16, u32)> {
    let sum = |pack: &[(u16, u16)], item: u16| -> u32 {
        pack.iter()
            .filter(|(i, n)| *i == item && *n > 0)
            .map(|(_, n)| u32::from(*n))
            .sum()
    };
    now.iter()
        .filter(|(_, n)| *n > 0)
        .map(|&(item, _)| {
            let gained = sum(now, item).saturating_sub(sum(before, item));
            (item, gained)
        })
        .filter(|&(_, gained)| gained > 0)
        .max_by_key(|&(item, gained)| {
            let full = gained * 1000 / u32::from(max(item).max(1));
            (gained > 1, full, std::cmp::Reverse(item))
        })
        .map(|(item, gained)| (item, gained.div_ceil(2)))
}

/// A yes to a question, or asking to come: `yes`, `sure`, `coming`, `team?`.
pub fn says_yes(text: &[u8]) -> bool {
    words(
        text,
        &[
            "yes",
            "y",
            "yea",
            "yeah",
            "yep",
            "yup",
            "ye",
            "sure",
            "ok",
            "okay",
            "k",
            "coming",
            "come",
            "follow",
            "following",
            "omw",
            "in",
        ],
    ) || super::orders::asks_to_team(text)
}

/// A no outranks it: `no, not coming`.
pub fn says_no(text: &[u8]) -> bool {
    words(text, &["no", "nope", "nah", "not", "cant", "pass", "later"])
}

fn words(text: &[u8], any: &[&str]) -> bool {
    text.split(|b| !b.is_ascii_alphanumeric())
        .any(|w| any.iter().any(|a| w.eq_ignore_ascii_case(a.as_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u32 = TICK_HZ;
    const YOU: u32 = 300;
    const KEY: u64 = 77;
    const TO: Bound = Bound {
        place: 3,
        at: [400.0, 0.0],
    };

    fn called() -> Notes {
        let n = Notes::new();
        n.world(1, 100);
        n.call(0, TO, [0.0, 0.0], 100);
        n
    }

    /// Bodies `who` at `x` metres along, for `secs` from `tick`.
    fn stand(n: &Notes, who: &[u8], x: f32, tick: u32, secs: u32) -> u32 {
        for s in 0..secs {
            for &me in who {
                n.beat(0, Some((me, [x, 0.0])), None, tick + s * S);
            }
        }
        tick + secs * S
    }

    #[test]
    fn three_leave_soon_and_two_only_after_a_wait() {
        let n = called();
        let t = stand(&n, &[2, 3, 5], 5.0, 100, 25);
        assert_eq!(n.run(0).leg(), Leg::Rally);
        stand(&n, &[2, 3, 5], 5.0, t, 10);
        assert_eq!(n.run(0).leg(), Leg::Out);
        assert!(n.run(0).going(5) && !n.run(0).going(0));
        assert_eq!([2, 3, 5].map(|me| n.run(0).turn(me).0), [0, 1, 2]);

        let n = called();
        let t = stand(&n, &[2, 3], 5.0, 100, 100);
        assert_eq!(n.run(0).leg(), Leg::Rally);
        stand(&n, &[2, 3], 5.0, t, 30);
        assert_eq!(n.run(0).leg(), Leg::Out);

        // One, and two who never came near, are no run.
        let n = called();
        let t = stand(&n, &[2], 5.0, 100, 100);
        stand(&n, &[3, 5], 60.0, t, 150);
        assert_eq!(n.run(0).leg(), Leg::Over);
    }

    #[test]
    fn a_run_goes_out_loots_and_comes_home() {
        let n = called();
        let t = stand(&n, &[2, 3, 5], 5.0, 100, 40);
        let t = stand(&n, &[2, 3, 5], 390.0, t, 5);
        assert_eq!(n.run(0).leg(), Leg::There);
        n.spent(0, 2);
        n.spent(0, 3);
        let t = stand(&n, &[2, 3, 5], 390.0, t, 5);
        assert_eq!(n.run(0).leg(), Leg::There, "one is still at it");
        n.spent(0, 5);
        let t = stand(&n, &[2, 3, 5], 390.0, t, 2);
        assert_eq!(n.run(0).leg(), Leg::Back);
        for me in [2, 3, 5] {
            assert!(n.run(0).on());
            n.off(0, me, t);
        }
        assert!(!n.run(0).on());
        assert!(!n.may_call(0, t));
        assert!(n.may_call(0, 100 + RUN_EVERY_TICKS));
        assert!(n.been(0, 3) && !n.been(0, 4));
    }

    #[test]
    fn whoever_is_ahead_waits_for_the_last_of_them_but_not_for_a_lost_one() {
        let n = called();
        let t = stand(&n, &[2, 3, 5], 5.0, 100, 40);
        let at = |n: &Notes, me: u8, x: f32| {
            n.beat(0, Some((me, [x, 0.0])), None, t);
        };
        at(&n, 2, 100.0);
        at(&n, 3, 90.0);
        at(&n, 5, 60.0);
        assert_eq!(n.run(0).wait_for(2, t), Some([60.0, 0.0]));
        assert_eq!(n.run(0).wait_for(5, t), None, "the last waits for nobody");
        at(&n, 2, 300.0);
        at(&n, 3, 290.0);
        assert_eq!(n.run(0).wait_for(2, t), None, "he is not coming");
    }

    /// Asked once, a yes holds the crew for the invite; the person counts for
    /// the pace; and not again within the hour.
    #[test]
    fn a_person_is_asked_waited_for_and_comes_once_an_hour() {
        let n = called();
        let t = stand(&n, &[2, 3, 5], 5.0, 100, 28);
        assert!(n.ask(0, YOU, KEY, t));
        assert!(!n.ask(0, YOU, KEY, t) && !n.ask(0, 301, 78, t));
        let t = stand(&n, &[2, 3, 5], 5.0, t, 20);
        assert_eq!(n.run(0).leg(), Leg::Rally, "waits for the answer");
        assert!(n.run(0).answering(YOU, t) && !n.run(0).answering(301, t));
        assert!(n.yes(0, YOU, KEY, [4.0, 0.0], t));
        assert!(!n.yes(0, 301, 78, [4.0, 0.0], t), "one chair");
        let mut t = t;
        for _ in 0..30 {
            n.beat(0, None, Some([4.0, 0.0]), t);
            t = stand(&n, &[2, 3, 5], 5.0, t, 1);
        }
        assert_eq!(n.run(0).leg(), Leg::Out);
        n.beat(0, Some((2, [60.0, 0.0])), Some([4.0, 0.0]), t);
        assert_eq!(n.run(0).wait_for(2, t), Some([4.0, 0.0]));
        assert!(!n.welcome(KEY, t) && n.welcome(78, t));
        assert!(n.welcome(KEY, t + GUEST_AGAIN_TICKS));
        // One crewmate and a guest are a run, once nobody else has come.
        let n = called();
        assert!(n.yes(0, YOU, KEY, [4.0, 0.0], 100));
        for t in (0..130).map(|s| 100 + s * S) {
            n.beat(0, Some((2, [5.0, 0.0])), Some([4.0, 0.0]), t);
        }
        assert_eq!(n.run(0).leg(), Leg::Out);
        // A no, or no answer: they leave without them, and nobody is held.
        let n = called();
        let t = stand(&n, &[2, 3, 5], 5.0, 100, 28);
        assert!(n.ask(0, YOU, KEY, t));
        n.no(0, YOU, t);
        stand(&n, &[2, 3, 5], 5.0, t, 5);
        assert_eq!(n.run(0).leg(), Leg::Out);
    }

    #[test]
    fn who_strikes_the_crew_is_off_its_runs_for_good_but_not_past_a_wipe() {
        let n = called();
        assert!(n.yes(0, YOU, KEY, [0.0; 2], 100));
        n.struck(KEY, 200);
        n.struck(KEY, 230);
        assert_eq!(n.recall(KEY).unwrap().struck, 1, "one fight");
        assert!(!n.run(0).guest().unwrap().trusted);
        let week = 7 * 24 * 60 * MINUTE;
        n.world(1, week);
        assert!(!n.welcome(KEY, week));
        // A full book keeps them before anybody else.
        for k in 0..2 * PEOPLE_MAX as u64 {
            n.greet(1000 + k, week + k as u32);
        }
        assert!(!n.welcome(KEY, week));
        n.world(1, week - S);
        assert!(!n.welcome(KEY, week), "a clock a second behind is the same");
        n.world(1, 50);
        assert!(n.welcome(KEY, 50), "another world");
    }

    #[test]
    fn a_guest_is_let_be_for_a_while_after_unless_they_strike() {
        let free = |n: &Notes, tick| n.guests(tick).any(|id| id == YOU);
        for strikes in [false, true] {
            let n = called();
            assert!(!free(&n, 100));
            assert!(n.yes(0, YOU, KEY, [0.0; 2], 100));
            assert!(free(&n, 100));
            // Nobody else came: it is called off.
            let over = 100 + RALLY_OFF_TICKS;
            n.beat(0, None, None, over);
            assert!(!n.run(0).on());
            assert!(free(&n, over + HOME_FREE_TICKS - 1));
            if strikes {
                n.struck(KEY, over + S);
                assert!(!free(&n, over + S));
            }
            assert!(!free(&n, over + HOME_FREE_TICKS));
        }
    }

    #[test]
    fn who_they_know_is_kept_past_a_restart_and_not_past_a_wipe() {
        const NAMED: u64 = NAMELESS - 1;
        let n = Notes::new();
        n.world(1, 50 * MINUTE);
        n.struck(NAMED, 50 * MINUTE);
        n.greet(KEY, 50 * MINUTE);
        n.struck(NAMELESS | KEY, 50 * MINUTE);
        let text = n.save_json().to_string();
        let back = || Notes::from_save(&serde_json::from_str(&text).unwrap()).unwrap();
        let (n, now) = (back(), 51 * MINUTE);
        n.world(1, now);
        assert!(!n.welcome(NAMED, now));
        assert!(n.greeted(KEY, now) && n.welcome(KEY, now));
        assert_eq!(n.recall(NAMELESS | KEY), None, "a session's id");
        let n = back();
        n.world(2, now);
        assert!(n.welcome(NAMED, now) && !n.greeted(KEY, now));
        assert!(Notes::from_save(&json!({"format": "gates-memory-1"})).is_err());
    }

    #[test]
    fn one_voice_a_crew_and_one_line_to_the_island() {
        let n = Notes::new();
        assert!(n.speak(0, 100));
        assert!(!n.speak(0, 100 + LOCAL_REST_TICKS - 1));
        assert!(n.speak(1, 100), "the other crew has its own");
        assert!(n.speak(0, 100 + LOCAL_REST_TICKS));
        assert!(n.tell_gate(9000, 100));
        assert!(!n.taunt(200) && !n.tell(200));
        let t = 100 + GLOBAL_REST_TICKS;
        assert!(!n.tell_gate(9000, t), "told of it already");
        assert!(n.taunt(t));
        assert!(!n.taunt(t + GLOBAL_REST_TICKS));
        assert!(n.tell(t + GLOBAL_REST_TICKS));
    }

    #[test]
    fn a_share_is_half_of_what_the_run_brought_in() {
        let max = |i: u16| if i == 9 { 1 } else { 1000 };
        let before = [(1, 500), (2, 10), (9, 1)];
        // Wood it had already is not shared; the second of two bows is a
        // lone thing, and scrap comes before it.
        let now = [(1, 500), (2, 10), (9, 1), (2, 21), (9, 1)];
        assert_eq!(share(&before, &now, max), Some((2, 11)));
        assert_eq!(
            share(&before, &[(1, 500), (9, 1), (9, 1)], max),
            Some((9, 1))
        );
        assert_eq!(share(&before, &before, max), None);
        assert_eq!(share(&before, &[(1, 400)], max), None);
    }

    #[test]
    fn a_yes_is_told_from_a_no() {
        for yes in ["yes", "Sure!", "ok coming", "team?", "y", "can I join"] {
            assert!(
                says_yes(yes.as_bytes()) && !says_no(yes.as_bytes()),
                "{yes}"
            );
        }
        for no in ["no", "nah im good", "not coming", "maybe later"] {
            assert!(says_no(no.as_bytes()), "{no}");
        }
        assert!(!says_yes(b"nice base"));
    }
}
