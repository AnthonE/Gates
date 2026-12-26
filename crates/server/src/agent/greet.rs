//! What an agent says to a person it does not know: a hello to a newcomer
//! it meets, one plain answer to a question on global chat, and, for a host
//! (`host = true` in its character), the offer to team up at THE GATE.
//!
//! Dozens of agents share an island, so nearly all of this is about holding
//! back. A newcomer is a person the eyes find bare
//! ([`Track::bare`](super::tracks::Track::bare)). A hello is said once to
//! each an hour, and not at all when another agent has just spoken near:
//! they have been greeted. A question is answered by whoever's turn comes
//! first ([`turn`]) and by nobody once anyone else has spoken.
//!
//! The lines are fixed and practical: what a player would tell another in
//! the first hour, true of the content as shipped (a test holds them to
//! it).

use super::intent::{Intent, Look};
use super::orders::{self, Asks};
use super::tracks::{Marks, Track, Tracks};
use protocol::Channel;
use sim_core::collide::Part;
use sim_core::input::BTN_CROUCH;
use sim_core::limits::TICK_HZ;

/// A newcomer this near is greeted, and one who walks on past the second
/// is let go.
pub const HELLO_M: f32 = 12.0;
pub const HELLO_LOST_M: f32 = 16.0;
/// Out of sight this long, the hello is let go.
pub const LOST_TICKS: u32 = 2 * TICK_HZ;
/// Faces them this long, then two bobs of a crouch, this long down and up.
pub const FACE_TICKS: u32 = 3 * TICK_HZ / 2;
pub const BOB_TICKS: u32 = TICK_HZ / 4;
/// Agents side by side start a hello this far apart, by player slot, so the
/// first one's line is heard before the next one's turn.
pub const HOLD_STEP_TICKS: u32 = 12;
pub const HOLD_STEPS: u32 = 8;
/// An agent's line on local chat keeps this one from a hello this long.
pub const HUSH_TICKS: u32 = 30 * TICK_HZ;
/// One hello a person, and one offer, in this long.
pub const AGAIN_TICKS: u32 = 60 * 60 * TICK_HZ;
/// A question is answered no sooner than this and, a turn at a time, no
/// later than [`TURNS`] of them after. A turn is longer than a line takes
/// to go round the shard.
pub const ANSWER_TICKS: u32 = 2 * TICK_HZ;
pub const TURN_TICKS: u32 = TICK_HZ / 2;
pub const TURNS: usize = 12;
/// An answer this late (a fight came first) is not given at all.
pub const ANSWER_LATE_TICKS: u32 = 3 * TICK_HZ;
/// One answer from an agent in this long.
pub const ANSWER_REST_TICKS: u32 = 10 * 60 * TICK_HZ;
/// A host speaks its offer this long after the invite: a refusal
/// ([`REFUSED`]) is back by then, and then there is nothing to say.
pub const TAKEN_TICKS: u32 = TICK_HZ;
/// In every word the shard sends back on a team verb it refuses
/// (`team::Refused::line`).
const REFUSED: &[u8] = b"] team: ";
/// A host's offer waits this long for its yes before it makes another.
pub const OFFER_TICKS: u32 = 60 * TICK_HZ;
/// A host whose people have all been gone this long leaves the team.
pub const DESERTED_TICKS: u32 = 10 * 60 * TICK_HZ;

/// What a host says with its invite, and to whoever asks for a team on
/// global chat while it waits.
pub const OFFER: &str = "New here? Press Y and I will come with you.";
pub const HOST_LINE: &str = "I am at THE GATE and free to team up. Say team? next to me.";

const LOCK: &str = "Put a lock on your door or anybody walks in.";
const GATE: &str = "THE GATE is near the middle of the island. Nobody can draw a weapon in there.";
const BAG: &str =
    "Hemp is the leafy plant that stands to your shoulder. Three of them make a sleeping bag.";
const WALLS: &str = "Twig rots in an hour. Get your walls up to wood.";
const STONE: &str =
    "Big boulders pay nothing. Stone is in the small ones: hit the glow and it goes faster.";

/// What a hello says, one of these by who it is said to. The last is only
/// for a body that can be asked: a society's team is its crew.
pub const HELLOS: [&str; 7] = [
    BAG,
    WALLS,
    LOCK,
    GATE,
    "Put a bag down before you go far. You can wake where it is.",
    STONE,
    "Say team? if you want a hand.",
];

/// The answer to a question ([`orders::asks`]).
pub fn answer(about: Asks) -> &'static str {
    match about {
        Asks::Wood => "Swing your bat at a tree for wood. A stone hatchet gets more a swing.",
        Asks::Stone => STONE,
        Asks::Cloth | Asks::Bag => BAG,
        Asks::Door => LOCK,
        Asks::Base => WALLS,
        Asks::Food => "Berries grow on bushes and mushrooms under the trees. [E] picks them.",
        Asks::Water => {
            "Lake water is good: stand in it and press H. The sea is salt and costs you health."
        }
        Asks::Gate => GATE,
    }
}

/// Whose turn it is to answer a question: this agent's place among all the
/// shard has named (`EventMsg::Agent`), in an order the question itself
/// deals, so every agent works out the same one with nothing said. A mark
/// outlives its player's connection, so two agents may hold different lists:
/// a name only one of them has moves its place by one at most.
pub fn turn(me: u32, agents: impl Iterator<Item = u32>, from: u32, text: &[u8]) -> usize {
    let asked = text
        .iter()
        .fold(from, |h, &b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    // Mixed (murmur3's finish): ids a digit apart land anywhere.
    let deal = |id: u32| {
        let mut h = asked ^ id.wrapping_mul(0x9e37_79b9);
        h = (h ^ (h >> 16)).wrapping_mul(0x85eb_ca6b);
        h = (h ^ (h >> 13)).wrapping_mul(0xc2b2_ae35);
        (h ^ (h >> 16), id)
    };
    let mine = deal(me);
    agents.filter(|&id| deal(id) < mine).count()
}

/// One chat line as the greeter hears it.
#[derive(Clone, Copy, Debug)]
pub struct Line<'a> {
    pub from: u32,
    /// An agent's, its own included.
    pub agent: bool,
    pub channel: Channel,
    pub text: &'a [u8],
    /// Its eyes have the speaker by it.
    pub near: bool,
}

#[derive(Clone, Copy, Debug)]
struct Hello {
    id: u32,
    /// When it turns to them.
    from: u32,
}

#[derive(Clone, Copy, Debug)]
struct Answer {
    line: &'static str,
    from: u32,
    due: u32,
}

#[derive(Default)]
pub struct Greeter {
    /// It greets and answers (`SurvivorOpts::neighbour`).
    neighbour: bool,
    /// It waits at THE GATE for newcomers (`SurvivorOpts::host`).
    host: bool,
    /// Who has been said hello to, by it or by an agent it heard.
    met: Marks,
    /// Who it has offered to team up with.
    offered: Marks,
    offer_at: Option<u32>,
    /// An invite out with its line not yet said.
    unsaid: Option<u32>,
    /// When an agent, itself included, last spoke on local chat.
    hushed: Option<u32>,
    hello: Option<Hello>,
    answer: Option<Answer>,
    answered: Option<u32>,
    deserted: Option<u32>,
    /// A hello's line, ready to be said.
    line: Option<(u32, &'static str)>,
}

impl Greeter {
    pub fn new(neighbour: bool, host: bool) -> Self {
        Self {
            neighbour,
            host,
            ..Self::default()
        }
    }

    pub fn host(&self) -> bool {
        self.host
    }

    /// A new session: its ticks and ids are another shard's, for all it
    /// knows.
    pub fn reset(&mut self) {
        *self = Self::new(self.neighbour, self.host);
    }

    /// A line heard, its own come back included. `waiting` is whether it is
    /// a host at THE GATE with a place for someone, and `turn` its place in
    /// the order ([`turn`]).
    pub fn heard(&mut self, said: Line, waiting: bool, turn: usize, tick: u32) {
        let Line {
            from,
            agent,
            channel,
            text,
            near,
        } = said;
        match channel {
            Channel::Team => {}
            Channel::Local => {
                if agent {
                    self.hushed = Some(tick);
                }
            }
            // The shard's own line, to it alone or to everyone.
            Channel::Global if from == 0 => {
                if self.unsaid.is_some() && text.windows(REFUSED.len()).any(|w| w == REFUSED) {
                    // They are on a team, or gone: the next one need not wait.
                    self.unsaid = None;
                    self.offer_at = None;
                }
            }
            Channel::Global => {
                // Answered, or talked over.
                if agent || self.answer.is_some_and(|a| a.from != from) {
                    self.answer = None;
                }
                if agent || since(self.answered, tick) < ANSWER_REST_TICKS {
                    return;
                }
                // One host is the only one who can say this, so it waits
                // for no turn.
                let (line, turn) = if waiting && !near && orders::wants_a_team(text) {
                    (HOST_LINE, 0)
                } else if let Some(about) = orders::asks(text)
                    .filter(|_| self.neighbour)
                    .filter(|_| turn < TURNS)
                {
                    (answer(about), turn as u32)
                } else {
                    return;
                };
                self.answer = Some(Answer {
                    line,
                    from,
                    due: tick.wrapping_add(ANSWER_TICKS + turn * TURN_TICKS),
                });
            }
        }
    }

    /// The answer whose turn has come, for global chat. Once.
    pub fn answer_due(&mut self, tick: u32) -> Option<&'static str> {
        let a = self.answer.filter(|a| reached(a.due, tick))?;
        self.answer = None;
        if tick.wrapping_sub(a.due) > ANSWER_LATE_TICKS {
            return None;
        }
        self.answered = Some(tick);
        Some(a.line)
    }

    /// A finished hello's line, for local chat, and who it is to. Once.
    pub fn take_line(&mut self) -> Option<(u32, &'static str)> {
        self.line.take()
    }

    /// `id` has had their hello, from a crewmate of its.
    pub fn met(&mut self, id: u32, tick: u32) {
        if self.hello.is_none_or(|h| h.id != id) {
            self.met.mark(id, tick);
        }
    }

    /// One frame of a hello: `None` while there is nobody to greet, else
    /// what the body does for it. `calm` is whether it has nothing better
    /// to do, `joins` whether it would team up if asked; `me` staggers the
    /// bodies standing together.
    pub fn frame(
        &mut self,
        tracks: &Tracks,
        me: u32,
        is_agent: impl Fn(u32) -> bool,
        calm: bool,
        joins: bool,
        tick: u32,
    ) -> Option<Intent> {
        let own = tracks.own()?;
        if !self.neighbour {
            return None;
        }
        let away = |t: &Track| (t.pos[0] - own.pos[0]).hypot(t.pos[2] - own.pos[2]);
        let new = |t: &Track| t.bare && t.active() && !t.wounded && !is_agent(t.id);
        if since(self.hushed, tick) < HUSH_TICKS {
            // Another agent spoke near: whoever is new here has been told
            // something already.
            for t in tracks.seen().filter(|t| t.visible && new(t)) {
                self.met.mark(t.id, tick);
            }
            self.hello = None;
            return None;
        }
        if !calm {
            self.hello = None;
            return None;
        }
        // A bob's lower eye may lose them behind a rise for a moment.
        let kept = |t: &Track| t.visible || tick.wrapping_sub(t.last_seen) < LOST_TICKS;
        let Some(h) = self.hello else {
            let (_, id) = tracks
                .seen()
                .filter(|t| t.visible && new(t) && !self.met.fresh(t.id, tick, AGAIN_TICKS))
                .map(|t| (away(t), t.id))
                .filter(|(d, _)| *d <= HELLO_M)
                .min_by(|a, b| a.0.total_cmp(&b.0))?;
            let step = protocol::player_id_slot(me) as u32 % HOLD_STEPS;
            self.hello = Some(Hello {
                id,
                from: tick.wrapping_add(step * HOLD_STEP_TICKS),
            });
            return None;
        };
        if !tracks
            .get(h.id)
            .is_some_and(|t| kept(t) && new(t) && away(t) <= HELLO_LOST_M)
        {
            self.hello = None;
            return None;
        }
        if !reached(h.from, tick) {
            return None;
        }
        self.met.mark(h.id, tick);
        let at = tick.wrapping_sub(h.from);
        let bob = at.checked_sub(FACE_TICKS).map(|t| t / BOB_TICKS);
        if bob.is_some_and(|b| b >= 4) {
            self.hello = None;
            let n = HELLOS.len() - usize::from(!joins);
            self.line = Some((h.id, HELLOS[h.id as usize % n]));
            return None;
        }
        Some(Intent {
            look: Look::Body {
                id: h.id,
                part: Part::Head.bits(),
            },
            buttons: match bob {
                Some(0 | 2) => BTN_CROUCH,
                _ => 0,
            },
            ..Intent::IDLE
        })
    }

    /// A host may offer `id` its team now.
    pub fn may_offer(&self, id: u32, tick: u32) -> bool {
        self.host
            && since(self.offer_at, tick) >= OFFER_TICKS
            && !self.offered.fresh(id, tick, AGAIN_TICKS)
    }

    /// The invite to `id` is on its way.
    pub fn offered(&mut self, id: u32, tick: u32) {
        self.offered.mark(id, tick);
        self.met.mark(id, tick);
        self.offer_at = Some(tick);
        self.unsaid = Some(tick);
    }

    /// An invite the shard took, its line still to be said. Once.
    pub fn offer_due(&mut self, tick: u32) -> bool {
        let due = self
            .unsaid
            .is_some_and(|at| tick.wrapping_sub(at) >= TAKEN_TICKS);
        if due {
            self.unsaid = None;
        }
        due
    }

    /// Whether a host on a team should leave it: nobody on it but itself
    /// has been awake for [`DESERTED_TICKS`]. `company` is whether someone
    /// is.
    pub fn deserted(&mut self, company: bool, tick: u32) -> bool {
        if company || !self.host {
            self.deserted = None;
            return false;
        }
        let from = *self.deserted.get_or_insert(tick);
        tick.wrapping_sub(from) >= DESERTED_TICKS
    }
}

/// Ticks since `at`, and for ever when it never was.
fn since(at: Option<u32>, tick: u32) -> u32 {
    at.map_or(u32::MAX, |at| tick.wrapping_sub(at))
}

fn reached(at: u32, tick: u32) -> bool {
    tick.wrapping_sub(at) < 1 << 31
}

#[cfg(test)]
mod tests {
    use super::*;

    const YOU: u32 = 300;

    /// A bare person `m` metres off, in sight.
    fn scene(m: f32) -> Tracks {
        let mut t = Tracks::new();
        t.reset(1, 1);
        t.place([0.0; 3]);
        t.stand(YOU, [0.0, 0.0, m], true);
        t.track_mut(YOU).unwrap().bare = true;
        t
    }

    /// Frames from `tick` for `n`: what it did, and what it said when.
    fn play(g: &mut Greeter, t: &Tracks, me: u32, tick: u32, n: u32) -> (u32, Option<u32>) {
        let (mut frames, mut said) = (0, None);
        for at in tick..tick + n {
            frames += u32::from(g.frame(t, me, |_| false, true, true, at).is_some());
            if g.take_line().is_some() {
                assert!(said.is_none(), "twice");
                said = Some(at);
            }
        }
        (frames, said)
    }

    fn line(from: u32, agent: bool, channel: Channel, text: &str) -> Line<'_> {
        Line {
            from,
            agent,
            channel,
            text: text.as_bytes(),
            near: false,
        }
    }

    const HOUR: u32 = AGAIN_TICKS;

    /// It turns to them, bobs twice and says one thing; then nothing to
    /// them for an hour, whatever they do.
    #[test]
    fn a_newcomer_gets_one_hello_an_hour() {
        let mut g = Greeter::new(true, false);
        let t = scene(8.0);
        let bobs: Vec<bool> = (0..FACE_TICKS + 4 * BOB_TICKS + 2)
            .filter_map(|at| g.frame(&t, 8, |_| false, true, true, 100 + at))
            .map(|i| {
                assert!(matches!(i.look, Look::Body { id: YOU, .. }));
                assert!(i.travel.is_none());
                i.buttons & BTN_CROUCH != 0
            })
            .collect();
        assert_eq!(bobs.iter().filter(|b| **b).count() as u32, 2 * BOB_TICKS);
        assert!(!bobs[0] && !bobs[bobs.len() - 1], "up at both ends");
        let ups = bobs.windows(2).filter(|w| !w[0] && w[1]).count();
        assert_eq!(ups, 2);
        assert!(g.take_line().is_some());
        assert_eq!(play(&mut g, &t, 8, 400, HOUR / 2), (0, None));
        assert!(play(&mut g, &t, 8, 400 + HOUR, 300).1.is_some());
    }

    /// Nobody else is greeted: too far, dressed, down, or an agent. Nor is
    /// anyone while the body is busy, or by a mind that talks for itself.
    #[test]
    fn a_hello_is_for_a_newcomer_and_a_quiet_moment() {
        let quiet = |t: &Tracks| play(&mut Greeter::new(true, false), t, 8, 100, 300);
        assert_eq!(quiet(&scene(HELLO_M + 1.0)), (0, None));
        for f in [
            (|t: &mut Track| t.bare = false) as fn(&mut Track),
            |t| t.wounded = true,
            |t| t.sleeping = true,
            |t| t.visible = false,
        ] {
            let mut t = scene(5.0);
            f(t.track_mut(YOU).unwrap());
            assert_eq!(quiet(&t), (0, None));
        }
        let t = scene(5.0);
        let mut g = Greeter::new(true, false);
        for at in 0..300 {
            assert!(g.frame(&t, 8, |id| id == YOU, true, true, at).is_none());
            assert!(g.frame(&t, 8, |_| false, false, true, at).is_none());
        }
        assert_eq!(
            play(&mut Greeter::new(false, true), &t, 8, 0, 300),
            (0, None)
        );
    }

    /// A village: eight agents in a row see one newcomer at once. One
    /// speaks; the rest hear it and take them for greeted.
    #[test]
    fn a_village_says_one_hello_between_them() {
        let t = scene(6.0);
        let mut crew: Vec<Greeter> = (0..8).map(|_| Greeter::new(true, false)).collect();
        let mut wire: Vec<u32> = Vec::new();
        let mut said = 0;
        for at in 100..100 + HOUR / 4 {
            if wire.first().is_some_and(|sent| at - sent >= 6) {
                wire.remove(0);
                for g in &mut crew {
                    g.heard(line(20, true, Channel::Local, "hi"), false, 0, at);
                }
            }
            for (i, g) in crew.iter_mut().enumerate() {
                g.frame(&t, 16 + i as u32, |_| false, true, true, at);
                if g.take_line().is_some() {
                    said += 1;
                    wire.push(at);
                }
            }
        }
        assert_eq!(said, 1);
    }

    /// Twenty agents hear a question on global chat; exactly one answers,
    /// whichever it falls to, and it is quiet for ten minutes after. An
    /// agent's question gets nothing.
    #[test]
    fn one_agent_of_twenty_answers_a_question() {
        let ids: Vec<u32> = (0..20).map(|i| 3 + 7 * i).collect();
        let ask = |crew: &mut Vec<Greeter>, text: &str, agent: bool, from: u32| {
            let mut wire: Vec<(u32, u32)> = Vec::new();
            let mut said = Vec::new();
            for (g, &me) in crew.iter_mut().zip(&ids) {
                let n = turn(me, ids.iter().copied(), YOU, text.as_bytes());
                g.heard(line(YOU, agent, Channel::Global, text), false, n, from);
            }
            for at in from..from + 12 * TICK_HZ {
                if let Some((_, who)) = wire.first().copied().filter(|w| at - w.0 >= 6) {
                    wire.remove(0);
                    for g in crew.iter_mut() {
                        g.heard(line(who, true, Channel::Global, "x"), false, 0, at);
                    }
                }
                for (g, &me) in crew.iter_mut().zip(&ids) {
                    if let Some(l) = g.answer_due(at) {
                        assert!(at - from >= ANSWER_TICKS);
                        said.push((me, l));
                        wire.push((at, me));
                    }
                }
            }
            said
        };
        let mut crew: Vec<Greeter> = ids.iter().map(|_| Greeter::new(true, false)).collect();
        let mut who = std::collections::BTreeSet::new();
        for (k, text) in ["where is stone?", "how do i get cloth", "what do i eat?"]
            .into_iter()
            .enumerate()
        {
            let said = ask(&mut crew, text, false, 1000 + 600 * k as u32);
            assert_eq!(said.len(), 1, "{text}: {said:?}");
            assert!(who.insert(said[0].0), "one that just answered rests");
        }
        assert!(ask(&mut crew, "where is stone?", true, 5000).is_empty());
        assert!(ask(&mut crew, "nice base", false, 6000).is_empty());
    }

    /// A person who speaks up after the question has answered it.
    #[test]
    fn a_question_talked_over_is_let_go() {
        let mut g = Greeter::new(true, false);
        let ask = |g: &mut Greeter, at| {
            g.heard(
                line(YOU, false, Channel::Global, "where is wood?"),
                false,
                0,
                at,
            );
        };
        ask(&mut g, 100);
        g.heard(
            line(301, false, Channel::Global, "trees lol"),
            false,
            0,
            130,
        );
        assert!((100..300).all(|at| g.answer_due(at).is_none()));
        ask(&mut g, 400);
        g.heard(line(YOU, false, Channel::Global, "pls"), false, 0, 430);
        assert!((400..600).any(|at| g.answer_due(at).is_some()));
    }

    /// A host waiting at THE GATE says so to whoever asks the island for a
    /// team; one who is busy, or has them beside it, does not.
    #[test]
    fn a_host_says_where_it_waits_and_offers_once() {
        let mut g = Greeter::new(false, true);
        let ask = |near| Line {
            near,
            ..line(YOU, false, Channel::Global, "team?")
        };
        g.heard(ask(false), false, 99, 10);
        g.heard(ask(true), true, 99, 10);
        assert!((10..200).all(|at| g.answer_due(at).is_none()));
        g.heard(ask(false), true, 99, 200);
        assert_eq!(
            (200..400).find_map(|at| g.answer_due(at)),
            Some(HOST_LINE),
            "its turn is not counted: only it can say this"
        );
        assert!(g.may_offer(YOU, 500));
        g.offered(YOU, 500);
        assert!(!g.offer_due(499 + TAKEN_TICKS), "it may yet be refused");
        assert!(g.offer_due(500 + TAKEN_TICKS) && !g.offer_due(501 + TAKEN_TICKS));
        assert!(!g.may_offer(301, 500 + OFFER_TICKS - 1), "one at a time");
        assert!(g.may_offer(301, 500 + OFFER_TICKS));
        assert!(!g.may_offer(YOU, 499 + AGAIN_TICKS), "a no is a no");
        assert!(g.may_offer(YOU, 500 + AGAIN_TICKS));
        // Left with a sleeper for ten minutes, it goes back to waiting.
        assert!(!g.deserted(false, 0));
        assert!(!g.deserted(true, 5000));
        assert!(!g.deserted(false, 6000));
        assert!(!g.deserted(false, 5999 + DESERTED_TICKS));
        assert!(g.deserted(false, 6000 + DESERTED_TICKS));
    }

    /// The shard refuses the invite: not a word of it, and whoever walks up
    /// next need not wait for it. Any other line of the shard's is nothing
    /// to do with it, nor with a question waiting for its answer.
    #[test]
    fn an_offer_the_shard_refused_is_not_spoken() {
        use crate::team::Refused;
        let server = |g: &mut Greeter, text: &str, at| {
            let text = protocol::ChatText::sanitize(text.as_bytes()).unwrap();
            let text = crate::admin::server_line(&text);
            let said = Line {
                text: text.as_bytes(),
                ..line(0, false, Channel::Global, "")
            };
            g.heard(said, true, 0, at);
        };
        for why in [Refused::Taken, Refused::TooFar, Refused::NoOne] {
            let mut g = Greeter::new(true, true);
            g.offered(YOU, 500);
            server(&mut g, "Welcome to the island", 502);
            server(&mut g, why.line(), 504);
            assert!((500..700).all(|at| !g.offer_due(at)), "{}", why.line());
            assert!(!g.may_offer(YOU, 510) && g.may_offer(301, 510));
        }
        let mut g = Greeter::new(true, true);
        g.offered(YOU, 500);
        g.heard(
            line(YOU, false, Channel::Global, "where is wood?"),
            false,
            0,
            500,
        );
        server(&mut g, "Welcome to the island", 502);
        assert!(g.offer_due(500 + TAKEN_TICKS));
        assert!((500..700).any(|at| g.answer_due(at).is_some()));
    }

    /// A village logs off, and its marks stay with the agents that were on
    /// while those that join after never hear of it. They still take turns:
    /// one agent goes first but for a question in twenty, and one always
    /// goes.
    #[test]
    fn a_stale_mark_does_not_put_two_agents_on_one_turn() {
        let (old, new) = (0..51u32, 51..75u32);
        let live: Vec<u32> = old.clone().chain(new).map(|i| 3 + 7 * i).collect();
        let gone: Vec<u32> = (0..12).map(|i| 5 + 7 * i).collect();
        let mut doubled = 0;
        const ASKED: u32 = 400;
        for q in 0..ASKED {
            let text = format!("where is stone {q}?");
            let turns: Vec<usize> = live
                .iter()
                .enumerate()
                .map(|(i, &me)| {
                    let stale = if old.contains(&(i as u32)) {
                        &gone[..]
                    } else {
                        &[]
                    };
                    let known = live.iter().chain(stale).copied();
                    turn(me, known, YOU + q, text.as_bytes())
                })
                .collect();
            let first = *turns.iter().min().unwrap();
            assert!(first < TURNS, "{first}");
            doubled += u32::from(turns.iter().filter(|&&t| t == first).count() > 1);
        }
        assert!(doubled * 20 < ASKED, "{doubled} of {ASKED}");
    }

    /// The lines fit the chat, and say what the content says.
    #[test]
    fn what_it_says_is_true() {
        use Asks::*;
        let answers = [Wood, Stone, Cloth, Bag, Door, Food, Water, Gate, Base].map(answer);
        for l in HELLOS.into_iter().chain(answers).chain([OFFER, HOST_LINE]) {
            assert!(protocol::ChatText::sanitize(l.as_bytes()).is_some(), "{l}");
        }
        let c = content::Content::from_sources(&crate::agent::wiki::SOURCES).unwrap();
        let picks = |id: &str| {
            let g = c.gatherables.iter().find(|g| g.id == id).unwrap();
            (g.hits, g.yield_per_hit.clone())
        };
        let bag = c.recipes.iter().find(|r| r.output == "item.sleeping_bag");
        let cloth = &bag.unwrap().inputs;
        assert_eq!(cloth.len(), 1);
        let hemp = picks("gather.hemp");
        assert_eq!(cloth[0].count, 3 * hemp.0 * hemp.1["hand"], "{BAG}");
        assert_eq!(
            c.balance.globals.decay_pct_per_period[&content::schema::Material::Twig],
            100,
            "{WALLS}"
        );
        let wood = picks("gather.tree").1;
        assert!(wood["item.bat"] < wood["item.hatchet_stone"]);
        assert!(picks("gather.stone_node").1.contains_key("item.bat"));
        assert!(c.balance.survival.drink_hp_cost > 0, "the sea costs health");
    }
}
