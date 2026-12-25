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
use sim_core::limits::TICK_HZ;

const MINUTE: u32 = 60 * TICK_HZ;
/// A crew goes out together this often.
pub const RUN_EVERY_TICKS: u32 = 45 * MINUTE;
/// A run is given up on after this long, whatever became of it.
pub const RUN_TICKS: u32 = 20 * MINUTE;
/// Whoever is this near the meeting place has come.
pub const RALLY_M: f32 = 15.0;
/// They leave with this many, no sooner than `RALLY_LEAST_TICKS`; after
/// `RALLY_TICKS`, with [`GO_LEAST`], and after `RALLY_OFF_TICKS` not at all.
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
/// One run a person in this long.
pub const GUEST_AGAIN_TICKS: u32 = 60 * MINUTE;
/// People kept count of.
pub const PEOPLE_MAX: usize = 64;
/// Two blows this close together are one fight.
const STRUCK_TICKS: u32 = 10 * TICK_HZ;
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
/// they have only that, else the id they wear this session.
pub fn who(core: &ClientCore, id: u32) -> u64 {
    let hash = |kind: u8, bytes: &[u8]| {
        let seed = 0xcbf2_9ce4_8422_2325 ^ u64::from(kind);
        let h = bytes.iter().fold(seed, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        h.max(1)
    };
    match core.tag(id) {
        Some(t) if !t.address.is_guest() => hash(1, &t.address.0),
        Some(t) if !t.name.is_empty() => hash(2, t.name.as_str().as_bytes()),
        _ => hash(3, &id.to_le_bytes()),
    }
}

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

#[derive(Clone, Copy, Debug, Default)]
struct Seat {
    at: [f32; 2],
    heard: Option<u32>,
    going: bool,
    /// Done looting there.
    spent: bool,
}

/// The person along.
#[derive(Clone, Copy, Debug)]
pub struct Guest {
    pub id: u32,
    pub key: u64,
    /// When they said yes.
    pub since: u32,
    at: [f32; 2],
    heard: u32,
}

/// Where a run goes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bound {
    /// Its index among `loot::places`.
    pub place: u16,
    pub at: [f32; 2],
    pub name: &'static str,
}

/// A crew's run.
#[derive(Clone, Copy, Debug, Default)]
pub struct Run {
    /// When it was called: which run this is.
    pub called: Option<u32>,
    pub to: Bound,
    pub home: [f32; 2],
    leg: Leg,
    /// The leg it is on began.
    began: u32,
    seats: [Seat; TEAM_MAX],
    asked: Option<(u32, u32)>,
    refused: bool,
    guest: Option<Guest>,
}

impl Run {
    pub fn leg(&self) -> Leg {
        self.leg
    }

    pub fn on(&self) -> bool {
        self.leg != Leg::Over
    }

    /// Whoever came along on it, or is about to; still named once it is
    /// over, for the founder to see off the team.
    pub fn guest(&self) -> Option<Guest> {
        self.guest
    }

    pub fn going(&self, me: u8) -> bool {
        self.on() && self.seats[usize::from(me)].going
    }

    pub fn spent(&self, me: u8) -> bool {
        self.seats[usize::from(me)].spent
    }

    /// Crewmates come to the meeting place, or out on the run.
    pub fn count(&self, tick: u32) -> usize {
        self.with(tick, FRESH_TICKS).count()
    }

    fn with(&self, tick: u32, within: u32) -> impl Iterator<Item = &Seat> {
        let rally = self.leg == Leg::Rally;
        let home = self.home;
        self.seats.iter().filter(move |s| {
            lately(s.heard, tick, within)
                && if rally {
                    apart(s.at, home) <= RALLY_M
                } else {
                    s.going
                }
        })
    }

    /// Whether `id` may be asked, or taken at their own asking.
    fn open(&self) -> bool {
        self.leg == Leg::Rally && self.guest.is_none()
    }

    /// The end of the leg it is on.
    pub fn end(&self) -> [f32; 2] {
        match self.leg {
            Leg::Out | Leg::There => self.to.at,
            _ => self.home,
        }
    }

    /// Where the last of them is, when body `me` is too far ahead of them.
    pub fn wait_for(&self, me: u8, tick: u32) -> Option<[f32; 2]> {
        if !matches!(self.leg, Leg::Out | Leg::Back) {
            return None;
        }
        let mine = self.seats[usize::from(me)].at;
        let end = self.end();
        let guest = self
            .guest
            .filter(|g| since(g.heard, tick) < 2 * FRESH_TICKS)
            .map(|g| g.at);
        self.with(tick, FRESH_TICKS)
            .map(|s| s.at)
            .chain(guest)
            .filter(|&at| apart(at, mine) <= LOST_M)
            .filter(|&at| apart(at, end) - apart(mine, end) > LAG_M)
            .max_by(|&a, &b| apart(a, end).total_cmp(&apart(b, end)))
    }

    fn turn(&mut self, leg: Leg, tick: u32) {
        self.leg = leg;
        self.began = tick;
    }

    fn advance(&mut self, tick: u32) {
        let Some(called) = self.called.filter(|_| self.on()) else {
            return;
        };
        let spent = since(self.began, tick);
        let gone = self.with(tick, GONE_TICKS).next().is_none();
        match self.leg {
            Leg::Over => {}
            Leg::Rally => {
                let here = self.with(tick, FRESH_TICKS).count();
                let enough = (here >= GO_WITH && spent >= RALLY_LEAST_TICKS)
                    || (here >= GO_LEAST && spent >= RALLY_TICKS);
                let asking = self.guest.is_none()
                    && !self.refused
                    && self
                        .asked
                        .is_some_and(|(_, at)| since(at, tick) < ANSWER_TICKS);
                let waiting = self.guest.is_some_and(|g| {
                    let said = since(g.since, tick);
                    let by =
                        since(g.heard, tick) < FRESH_TICKS && apart(g.at, self.home) <= RALLY_M;
                    said < INVITE_WAIT_TICKS || (!by && said < GUEST_WAIT_TICKS)
                });
                if enough && !asking && !waiting {
                    let home = self.home;
                    for s in &mut self.seats {
                        s.going =
                            lately(s.heard, tick, FRESH_TICKS) && apart(s.at, home) <= RALLY_M;
                    }
                    self.turn(Leg::Out, tick);
                } else if spent >= RALLY_OFF_TICKS {
                    self.turn(Leg::Over, tick);
                }
            }
            Leg::Out => {
                let to = self.to.at;
                if self
                    .with(tick, FRESH_TICKS)
                    .any(|s| apart(s.at, to) <= THERE_M)
                {
                    self.turn(Leg::There, tick);
                } else if gone {
                    self.turn(Leg::Over, tick);
                } else if spent >= LEG_TICKS {
                    self.turn(Leg::Back, tick);
                }
            }
            Leg::There => {
                if gone {
                    self.turn(Leg::Over, tick);
                } else if spent >= THERE_TICKS || self.with(tick, GONE_TICKS).all(|s| s.spent) {
                    self.turn(Leg::Back, tick);
                }
            }
            Leg::Back => {
                if gone || spent >= LEG_TICKS {
                    self.turn(Leg::Over, tick);
                }
            }
        }
        if since(called, tick) >= RUN_TICKS + RALLY_OFF_TICKS {
            self.turn(Leg::Over, tick);
        }
    }
}

/// What is remembered of a person.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Known {
    key: u64,
    last: u32,
    /// Fights they started with the crew, or with its walls.
    pub struck: u8,
    struck_at: Option<u32>,
    /// Times they did it a good turn.
    pub helped: u8,
    greeted: Option<u32>,
    pub warned: Option<u32>,
    thanked: Option<u32>,
    ran: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Crew {
    run: Run,
    /// The place before last and the last.
    been: [Option<u16>; 2],
    spoke: Option<u32>,
}

/// The village's own notes, one lock for all of them: written once a second
/// a body, and by whoever speaks.
#[derive(Debug)]
pub struct Notes {
    world: Option<(u64, u32)>,
    crews: [Crew; MAX_CREWS],
    /// When it last spoke to the island, answered a rival, and told of THE
    /// GATE (the hour it opens).
    told: Option<u32>,
    taunted: Option<u32>,
    gate: Option<u32>,
    people: [Known; PEOPLE_MAX],
}

impl Default for Notes {
    fn default() -> Self {
        Self::new()
    }
}

const NOBODY: Known = Known {
    key: 0,
    last: 0,
    struck: 0,
    struck_at: None,
    helped: 0,
    greeted: None,
    warned: None,
    thanked: None,
    ran: None,
};

impl Notes {
    pub const fn new() -> Self {
        const SEAT: Seat = Seat {
            at: [0.0; 2],
            heard: None,
            going: false,
            spent: false,
        };
        const CREW: Crew = Crew {
            run: Run {
                called: None,
                to: Bound {
                    place: 0,
                    at: [0.0; 2],
                    name: "",
                },
                home: [0.0; 2],
                leg: Leg::Over,
                began: 0,
                seats: [SEAT; TEAM_MAX],
                asked: None,
                refused: false,
                guest: None,
            },
            been: [None; 2],
            spoke: None,
        };
        Self {
            world: None,
            crews: [CREW; MAX_CREWS],
            told: None,
            taunted: None,
            gate: None,
            people: [NOBODY; PEOPLE_MAX],
        }
    }

    fn crew(&mut self, crew: u8) -> &mut Crew {
        &mut self.crews[usize::from(crew) % MAX_CREWS]
    }

    /// The clock and the island one of its bodies is on: another island, or
    /// the same one wiped, and all of this is forgotten.
    pub fn world(&mut self, seed: u64, tick: u32) {
        let known = self
            .world
            .is_some_and(|(s, at)| s == seed && at.saturating_sub(tick) < REWOUND_TICKS);
        if !known {
            *self = Self::new();
        }
        let last = self.world.map_or(tick, |(_, at)| at.max(tick));
        self.world = Some((seed, last));
    }

    // --- the run ---

    pub fn run(&self, crew: u8) -> &Run {
        &self.crews[usize::from(crew) % MAX_CREWS].run
    }

    /// Whether the founder may call one now. The first is a whole
    /// [`RUN_EVERY_TICKS`] after it first asks: a crew has a base to see to.
    pub fn may_call(&mut self, crew: u8, tick: u32) -> bool {
        let run = &mut self.crew(crew).run;
        let last = *run.called.get_or_insert(tick);
        !run.on() && since(last, tick) >= RUN_EVERY_TICKS
    }

    /// Whether crew `crew` has been to `place` on one of its last two runs.
    pub fn been(&self, crew: u8, place: u16) -> bool {
        self.crews[usize::from(crew) % MAX_CREWS]
            .been
            .contains(&Some(place))
    }

    pub fn call(&mut self, crew: u8, to: Bound, home: [f32; 2], tick: u32) {
        let c = self.crew(crew);
        c.been = [c.been[1], Some(to.place)];
        c.run = Run {
            called: Some(tick),
            to,
            home,
            leg: Leg::Rally,
            began: tick,
            ..Run::default()
        };
    }

    /// Where body `me` is, once a second while it is on the run, and where
    /// it has the person along. Moves the run on; anybody's call does.
    pub fn beat(
        &mut self,
        crew: u8,
        me: Option<(u8, [f32; 2])>,
        guest: Option<[f32; 2]>,
        tick: u32,
    ) -> Run {
        let run = &mut self.crew(crew).run;
        if let Some((me, at)) = me.filter(|_| run.on()) {
            let s = &mut run.seats[usize::from(me)];
            s.at = at;
            s.heard = Some(tick);
        }
        if let (Some(g), Some(at)) = (run.guest.as_mut(), guest) {
            g.at = at;
            g.heard = tick;
        }
        let was = run.leg;
        run.advance(tick);
        let run = *run;
        if was == Leg::Rally && run.leg == Leg::Out {
            if let Some(g) = run.guest {
                self.person(g.key, tick).ran = Some(tick);
            }
        }
        run
    }

    /// Body `me` has all it can carry from the place.
    pub fn spent(&mut self, crew: u8, me: u8) {
        self.crew(crew).run.seats[usize::from(me)].spent = true;
    }

    /// Body `me` is off the run: home, or dead.
    pub fn off(&mut self, crew: u8, me: u8, tick: u32) {
        let run = &mut self.crew(crew).run;
        run.seats[usize::from(me)] = Seat::default();
        run.advance(tick);
    }

    /// Whether `key` is welcome on a run at all.
    pub fn welcome(&self, key: u64, tick: u32) -> bool {
        self.recall(key)
            .is_none_or(|k| k.struck == 0 && !lately(k.ran, tick, GUEST_AGAIN_TICKS))
    }

    /// Whether to ask them: once a run, and one person a run.
    pub fn may_ask(&self, crew: u8, id: u32, key: u64, tick: u32) -> bool {
        let run = self.run(crew);
        run.open()
            && run.asked.is_none_or(|(who, at)| {
                who != id && (run.refused || since(at, tick) >= ANSWER_TICKS)
            })
            && self.welcome(key, tick)
    }

    pub fn asked(&mut self, crew: u8, id: u32, tick: u32) {
        let run = &mut self.crew(crew).run;
        run.asked = Some((id, tick));
        run.refused = false;
    }

    /// `id`, standing by, said yes, or asked to come. True when they are in,
    /// for whoever heard it first.
    pub fn yes(&mut self, crew: u8, id: u32, key: u64, at: [f32; 2], tick: u32) -> bool {
        if !self.run(crew).open() || !self.welcome(key, tick) {
            return false;
        }
        self.crew(crew).run.guest = Some(Guest {
            id,
            key,
            since: tick,
            at,
            heard: tick,
        });
        true
    }

    /// Whether what `id` says now answers a question.
    pub fn answering(&self, crew: u8, id: u32, tick: u32) -> bool {
        let run = self.run(crew);
        run.open()
            && run
                .asked
                .is_some_and(|(who, at)| who == id && since(at, tick) < ANSWER_TICKS)
    }

    pub fn no(&mut self, crew: u8, id: u32) {
        let run = &mut self.crew(crew).run;
        run.refused |= run.asked.is_some_and(|(who, _)| who == id);
    }

    /// They are off the team, and nobody's guest.
    pub fn seen_off(&mut self, crew: u8) {
        self.crew(crew).run.guest = None;
    }

    // --- who may speak ---

    /// The crew's turn to say something nobody asked for. Taken by asking.
    pub fn speak(&mut self, crew: u8, tick: u32) -> bool {
        let c = self.crew(crew);
        let free = !lately(c.spoke, tick, LOCAL_REST_TICKS);
        if free {
            c.spoke = Some(tick);
        }
        free
    }

    /// One of the crew has spoken: an answer waits for no turn.
    pub fn spoken(&mut self, crew: u8, tick: u32) {
        self.crew(crew).spoke = Some(tick);
    }

    /// The village's turn to tell the island something. Taken by asking.
    pub fn tell(&mut self, tick: u32) -> bool {
        let free = !lately(self.told, tick, GLOBAL_REST_TICKS);
        if free {
            self.told = Some(tick);
        }
        free
    }

    /// One of them has, answering somebody.
    pub fn telling(&mut self, tick: u32) {
        self.told = Some(tick);
    }

    /// The village's turn to tell the island THE GATE opens at `at`.
    pub fn tell_gate(&mut self, at: u32, tick: u32) -> bool {
        if self.gate == Some(at) || !self.tell(tick) {
            return false;
        }
        self.gate = Some(at);
        true
    }

    /// ...and to answer another village.
    pub fn taunt(&mut self, tick: u32) -> bool {
        if lately(self.taunted, tick, TAUNT_REST_TICKS) || !self.tell(tick) {
            return false;
        }
        self.taunted = Some(tick);
        true
    }

    // --- who they are ---

    pub fn recall(&self, key: u64) -> Option<&Known> {
        self.people.iter().find(|k| k.key == key && key != 0)
    }

    /// The row for `key`. A full book forgets whoever it has heard of least
    /// lately, the ones who struck the crew last of all.
    fn person(&mut self, key: u64, tick: u32) -> &mut Known {
        let i = self
            .people
            .iter()
            .position(|k| k.key == key)
            .or_else(|| self.people.iter().position(|k| k.key == 0))
            .unwrap_or_else(|| {
                (0..PEOPLE_MAX)
                    .max_by_key(|&i| {
                        let k = &self.people[i];
                        (k.struck == 0, since(k.last, tick))
                    })
                    .unwrap_or(0)
            });
        let k = &mut self.people[i];
        if k.key != key {
            *k = Known { key, ..NOBODY };
        }
        k.last = tick;
        k
    }

    /// They struck one of the crew, or its base: off any run, for good.
    pub fn struck(&mut self, key: u64, tick: u32) {
        for c in &mut self.crews {
            if c.run.guest.is_some_and(|g| g.key == key) {
                // Still on the team until the founder has seen to it.
                if let Some(g) = c.run.guest.as_mut() {
                    g.key = 0;
                }
            }
        }
        let k = self.person(key, tick);
        if !lately(k.struck_at, tick, STRUCK_TICKS) {
            k.struck = k.struck.saturating_add(1);
        }
        k.struck_at = Some(tick);
    }

    /// They did the crew a good turn. True when it is to be thanked for.
    pub fn helped(&mut self, key: u64, tick: u32) -> bool {
        let k = self.person(key, tick);
        if lately(k.thanked, tick, THANKS_AGAIN_TICKS) {
            return false;
        }
        k.helped = k.helped.saturating_add(1);
        k.thanked = Some(tick);
        true
    }

    /// Whether they have had their hello.
    pub fn greeted(&self, key: u64, tick: u32) -> bool {
        self.recall(key)
            .is_some_and(|k| lately(k.greeted, tick, GREET_AGAIN_TICKS))
    }

    pub fn greet(&mut self, key: u64, tick: u32) {
        self.person(key, tick).greeted = Some(tick);
    }

    /// Ticks since they were last warned off, if that still stands.
    pub fn warned(&self, key: u64, tick: u32) -> Option<u32> {
        self.recall(key)?
            .warned
            .map(|at| since(at, tick))
            .filter(|&d| d < WARN_AGAIN_TICKS)
    }

    pub fn warn(&mut self, key: u64, tick: u32) {
        self.person(key, tick).warned = Some(tick);
    }
}

impl Guest {
    /// Still one of them: they have not turned on the crew.
    pub fn trusted(&self) -> bool {
        self.key != 0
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
        name: "Old Keep",
    };

    fn called() -> Notes {
        let mut n = Notes::new();
        n.world(1, 100);
        n.call(0, TO, [0.0, 0.0], 100);
        n
    }

    /// Bodies `who` at `x` metres along, for `secs` from `tick`.
    fn stand(n: &mut Notes, who: &[u8], x: f32, tick: u32, secs: u32) -> u32 {
        for s in 0..secs {
            for &me in who {
                n.beat(0, Some((me, [x, 0.0])), None, tick + s * S);
            }
        }
        tick + secs * S
    }

    #[test]
    fn three_leave_soon_and_two_only_after_a_wait() {
        let mut n = called();
        let t = stand(&mut n, &[2, 3, 5], 5.0, 100, 25);
        assert_eq!(n.run(0).leg(), Leg::Rally);
        stand(&mut n, &[2, 3, 5], 5.0, t, 10);
        assert_eq!(n.run(0).leg(), Leg::Out);
        assert!(n.run(0).going(5) && !n.run(0).going(0));

        let mut n = called();
        let t = stand(&mut n, &[2, 3], 5.0, 100, 100);
        assert_eq!(n.run(0).leg(), Leg::Rally);
        stand(&mut n, &[2, 3], 5.0, t, 30);
        assert_eq!(n.run(0).leg(), Leg::Out);

        // One, and two who never came near, are no run.
        let mut n = called();
        let t = stand(&mut n, &[2], 5.0, 100, 100);
        stand(&mut n, &[3, 5], 60.0, t, 150);
        assert_eq!(n.run(0).leg(), Leg::Over);
    }

    #[test]
    fn a_run_goes_out_loots_and_comes_home() {
        let mut n = called();
        let t = stand(&mut n, &[2, 3, 5], 5.0, 100, 40);
        let t = stand(&mut n, &[2, 3, 5], 390.0, t, 5);
        assert_eq!(n.run(0).leg(), Leg::There);
        n.spent(0, 2);
        n.spent(0, 3);
        let t = stand(&mut n, &[2, 3, 5], 390.0, t, 5);
        assert_eq!(n.run(0).leg(), Leg::There, "one is still at it");
        n.spent(0, 5);
        let t = stand(&mut n, &[2, 3, 5], 390.0, t, 2);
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
        let mut n = called();
        let t = stand(&mut n, &[2, 3, 5], 5.0, 100, 40);
        let at = |n: &mut Notes, me: u8, x: f32| {
            n.beat(0, Some((me, [x, 0.0])), None, t);
        };
        at(&mut n, 2, 100.0);
        at(&mut n, 3, 90.0);
        at(&mut n, 5, 60.0);
        assert_eq!(n.run(0).wait_for(2, t), Some([60.0, 0.0]));
        assert_eq!(n.run(0).wait_for(5, t), None, "the last waits for nobody");
        at(&mut n, 2, 300.0);
        at(&mut n, 3, 290.0);
        assert_eq!(n.run(0).wait_for(2, t), None, "he is not coming");
    }

    /// Asked once, a yes holds the crew for the invite; the person counts for
    /// the pace; and not again within the hour.
    #[test]
    fn a_person_is_asked_waited_for_and_comes_once_an_hour() {
        let mut n = called();
        let t = stand(&mut n, &[2, 3, 5], 5.0, 100, 28);
        assert!(n.may_ask(0, YOU, KEY, t));
        n.asked(0, YOU, t);
        assert!(!n.may_ask(0, YOU, KEY, t) && !n.may_ask(0, 301, 78, t));
        let t = stand(&mut n, &[2, 3, 5], 5.0, t, 20);
        assert_eq!(n.run(0).leg(), Leg::Rally, "waits for the answer");
        assert!(n.answering(0, YOU, t) && !n.answering(0, 301, t));
        assert!(n.yes(0, YOU, KEY, [4.0, 0.0], t));
        assert!(!n.yes(0, 301, 78, [4.0, 0.0], t), "one chair");
        let mut t = t;
        for _ in 0..30 {
            n.beat(0, None, Some([4.0, 0.0]), t);
            t = stand(&mut n, &[2, 3, 5], 5.0, t, 1);
        }
        assert_eq!(n.run(0).leg(), Leg::Out);
        n.beat(0, Some((2, [60.0, 0.0])), Some([4.0, 0.0]), t);
        assert_eq!(n.run(0).wait_for(2, t), Some([4.0, 0.0]));
        assert!(!n.welcome(KEY, t) && n.welcome(78, t));
        assert!(n.welcome(KEY, t + GUEST_AGAIN_TICKS));
        // A no, or no answer: they leave without them, and nobody is held.
        let mut n = called();
        let t = stand(&mut n, &[2, 3, 5], 5.0, 100, 28);
        n.asked(0, YOU, t);
        n.no(0, YOU);
        stand(&mut n, &[2, 3, 5], 5.0, t, 5);
        assert_eq!(n.run(0).leg(), Leg::Out);
    }

    #[test]
    fn who_strikes_the_crew_is_off_its_runs_for_good_but_not_past_a_wipe() {
        let mut n = called();
        assert!(n.yes(0, YOU, KEY, [0.0; 2], 100));
        n.struck(KEY, 200);
        n.struck(KEY, 230);
        assert_eq!(n.recall(KEY).unwrap().struck, 1, "one fight");
        assert!(!n.run(0).guest().unwrap().trusted());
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
    fn one_voice_a_crew_and_one_line_to_the_island() {
        let mut n = Notes::new();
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
