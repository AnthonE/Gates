//! A villager among its crew and with the people it meets: the run they go
//! on together and whoever comes along (`agent::company`), what it says and
//! when (`agent::voices`), and what it tells its crew of a person. The
//! village's notes decide; here is what this body sees, hears and does
//! about it.

use super::*;
use crate::agent::combat::struck_at;
use crate::agent::company::{self, Bound, Leg, Notes, Run};
use crate::agent::orders::asks_to_team;
use crate::agent::outing::Due;
use crate::agent::society::Board;
use crate::agent::voices::{self, Cue};
use protocol::Channel;
use sim_core::landmark::LandmarkKind;

/// A run goes no farther than this, metres.
const RUN_M: f32 = 800.0;
/// The meeting place stands this far from home's middle, towards THE GATE:
/// out of the doors' way, where a visitor comes from.
const MEET_M: f32 = 16.0;
/// How far apart they stand there.
const STAND_M: f32 = 2.5;
/// Somebody this near is asked along; and anybody in earshot is heard.
const ASK_M: f32 = 15.0;
const HEAR_M: f32 = 20.0;
/// A loot run that ends this near a place has been through it.
const LOOTED_M: f32 = 45.0;
/// A guard gives its warning from this near, metres.
const WARN_M: f32 = 16.0;
/// Stands for the others no longer than this at a time.
const HOLD_TICKS: u32 = 45 * TICK_HZ;
/// A share is handed over within this long, to someone this near.
const SHARE_TICKS: u32 = 45 * TICK_HZ;
const SHARE_M: f32 = 25.0;
/// A walk to the meeting place that found no way is tried again after this.
const LOST_TICKS: u32 = 20 * TICK_HZ;
/// Somebody on the team who is none of theirs is let go after this.
const ODD_TICKS: u32 = 60 * TICK_HZ;
/// The founder comes back to the door for a guest from this near.
const BRING_IN_M: f32 = 250.0;
/// The least health a run is joined with, per cent, and its founder's crew
/// needs this many awake on the team to call one.
const JOIN_HP_PCT: u32 = 60;

type Pack = [(u16, u16); INV_SLOTS];

/// This body's own part in it.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CrewLife {
    /// The last run it is done with, by when it was called.
    quit: Option<u32>,
    /// What it carried as the run set out, and which run.
    pack: Option<(u32, Pack)>,
    /// What it is handing whoever came along, since when.
    sharing: Option<(u16, u32, u32)>,
    /// The run whose place it has thought of the crates of.
    knows: Option<u32>,
    /// It found no way to the meeting place.
    lost: Option<u32>,
    /// Standing for the others since.
    held: Option<u32>,
    /// Who the founder has asked onto the team for this run.
    invited: u32,
    /// Whoever is along now: never a quarry.
    pub guest: u32,
    /// A person near last spoke, or one on global chat.
    talked: Option<u32>,
    global: Option<u32>,
    /// Somebody to thank.
    thank: bool,
    /// Another village spoke to the island.
    rival: bool,
    odd: Option<(u32, u32)>,
}

fn at(body: &EntityState) -> [f32; 2] {
    [body.qx as f32 * POS_XZ_Q, body.qz as f32 * POS_XZ_Q]
}

fn off(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn pack(core: &ClientCore) -> Pack {
    let mut out = [(0, 0); INV_SLOTS];
    for (o, s) in out.iter_mut().zip(&core.inv[..INV_SLOTS]) {
        *o = (s.item, s.count);
    }
    out
}

/// A landmark as a crew speaks of it, and its vault once the vaults open.
fn called(kind: LandmarkKind, vault: bool) -> &'static str {
    let (place, vaults) = match kind {
        LandmarkKind::Mast => ("the Radio Mast", "the vault at the Radio Mast"),
        LandmarkKind::Ruin => ("the Old Keep", "the vault at the Old Keep"),
        LandmarkKind::Tower => ("the Watchtower", "the vault at the Watchtower"),
        LandmarkKind::Stones => ("the Standing Stones", "the vault at the Standing Stones"),
        LandmarkKind::Yard => ("the Container Yard", "the vault at the Container Yard"),
        LandmarkKind::Anvil => ("Anvil Rock", "the vault at Anvil Rock"),
        LandmarkKind::Arch => ("Arch Rock", "the vault at Arch Rock"),
        LandmarkKind::Spires => ("the Spires", "the vault at the Spires"),
        LandmarkKind::Quarry => ("the Stone Quarry", "the vault at the Stone Quarry"),
        LandmarkKind::Relay => ("the Relay Station", "the vault at the Relay Station"),
    };
    if vault {
        vaults
    } else {
        place
    }
}

/// The landmark at `place` (an index among `loot::places`).
fn landmark(haven: &Haven, place: u16) -> Option<LandmarkKind> {
    let k = usize::from(place).checked_sub(1 + haven.minor.len())?;
    haven.marks.get(k).map(|m| m.kind)
}

fn place_name(core: &ClientCore, place: u16) -> Option<&'static str> {
    landmark(core.haven(), place).map(|kind| called(kind, core.arc.gate_open()))
}

/// Where crew `crew` goes next from `home`: the nearest landmark that keeps
/// crates, one nobody of the village has lately been through, and not one
/// of its last two, while there is another.
fn bound(core: &ClientCore, notes: &Notes, crew: u8, home: [f32; 2], tick: u32) -> Option<Bound> {
    loot::places(core.haven())
        .filter(|&(place, at)| landmark(core.haven(), place).is_some() && off(at, home) <= RUN_M)
        .min_by(|a, b| {
            let key = |p: &(u16, [f32; 2])| {
                let bare = notes.looted(p.0, tick, loot::EMPTY_TICKS);
                (bare, notes.been(crew, p.0), off(p.1, home))
            };
            let (a, b) = (key(a), key(b));
            (a.0, a.1).cmp(&(b.0, b.1)).then(a.2.total_cmp(&b.2))
        })
        .map(|(place, at)| Bound { place, at })
}

impl Survivor {
    fn village(&self) -> Option<(Society, &'static Board)> {
        self.society.and_then(|s| Some((s, s.board?)))
    }

    /// The crew's run and its people, once a second, after
    /// [`Self::look_abroad`].
    pub(super) fn look_crew(&mut self, core: &ClientCore, body: &EntityState, tick: u32) {
        self.memory.abroad.company = None;
        self.memory.abroad.guest = 0;
        let Some((soc, board)) = self.village() else {
            self.life.guest = 0;
            return;
        };
        let here = at(body);
        let notes = board.notes();
        notes.world(core.predict.seed(), tick);
        if soc.founder() {
            self.lead(core, notes, soc.crew_no, tick);
        }
        let run = notes.run(soc.crew_no);
        // The founder only sees them off.
        let mine = !soc.founder() && (self.goal() == Some(Goal::GroupRun) || run.going(soc.me));
        let guest = run.guest().and_then(|g| self.sighted(core, g.id));
        let run = notes.beat(soc.crew_no, mine.then_some((soc.me, here)), guest, tick);
        self.memory.abroad.guest = run.guest().map_or(0, |g| g.id);
        self.life.guest = run
            .guest()
            .filter(|g| run.on() && g.trusted)
            .map_or(0, |g| g.id);
        self.memory.abroad.company = self.due(core, notes, soc, &run, here, tick);
        self.watch_people(core, notes, tick);
        if self.goal().is_none_or(|g| !urgent(g, true)) && !self.combat.engaged() {
            self.crew_voice(core, notes, soc, &run, here, tick);
        }
    }

    /// Where `id` is: in its own sight, else as its team's map has them.
    fn sighted(&self, core: &ClientCore, id: u32) -> Option<[f32; 2]> {
        let seen = self.tracks.get(id).filter(|t| t.visible && t.active());
        seen.map(|t| [t.pos[0], t.pos[2]]).or_else(|| {
            let team = core.team();
            let m = team.members().iter().find(|m| m.id == id)?;
            (m.state == protocol::TEAM_AWAKE)
                .then(|| [f32::from(m.x_m) + 0.5, f32::from(m.z_m) + 0.5])
        })
    }

    /// The founder's part: the runs called, and whoever came along seen off
    /// the team once theirs is over.
    fn lead(&mut self, core: &ClientCore, notes: &Notes, crew: u8, tick: u32) {
        let team = *core.team();
        let run = notes.run(crew);
        let guest = run.guest().map(|g| (g.id, run.on() && g.trusted));
        // Theirs is over, or they are nobody's guest: a run cut off by a
        // restart leaves one too.
        let odd = team
            .members()
            .iter()
            .map(|m| m.id)
            .find(|&id| {
                id != core.player_id
                    && !core.is_agent(id)
                    && !self.kin.is_kin(id)
                    && guest != Some((id, true))
            })
            .filter(|_| team.leader == core.player_id);
        self.life.odd = odd.map(|id| match self.life.odd {
            Some((was, since)) if was == id => (id, since),
            _ => (id, tick),
        });
        if let Some((id, since)) = self.life.odd {
            let guests = guest.is_some_and(|(g, _)| g == id);
            if (guests || tick.wrapping_sub(since) >= ODD_TICKS)
                && self.queue(|b| protocol::encode_action_team(protocol::TEAM_OP_KICK, id, b))
            {
                self.life.odd = None;
            }
        } else if guest.is_some_and(|(id, on)| !on && !team.has(id)) {
            notes.seen_off(crew);
        }
        let sense = self.senses.society;
        let ready = sense.founded
            && usize::from(sense.crew_on_team) >= company::GO_LEAST
            && sense.intruders.count == 0
            && self.memory.home.state == HomeState::Built
            && !self.memory.abroad.stray_home
            && !self.memory.abroad.last_minutes
            && !self.memory.home.attacked
            && self.column.is_none()
            && crown::awake(core).is_none();
        let Some(home) = self.patrol_centre().filter(|_| ready) else {
            return;
        };
        if !notes.may_call(crew, tick) {
            return;
        }
        if let Some(to) = bound(core, notes, crew, home, tick) {
            let door = crate::agent::shop::toward_gate(core, home, MEET_M);
            notes.call(crew, to, door, tick);
            self.life.invited = 0;
        }
    }

    /// What the run asks of this body now.
    fn due(
        &mut self,
        core: &ClientCore,
        notes: &Notes,
        soc: Society,
        run: &Run,
        here: [f32; 2],
        tick: u32,
    ) -> Option<Due> {
        let lost = self
            .life
            .lost
            .is_some_and(|at| tick.wrapping_sub(at) < LOST_TICKS);
        if !run.on() || self.life.quit == run.called || (lost && run.leg() == Leg::Rally) {
            return None;
        }
        if soc.founder() {
            let team = core.team();
            let room = team.count == 0
                || (team.leader == core.player_id && usize::from(team.count) < protocol::TEAM_MAX);
            let done = run
                .guest()
                .is_some_and(|g| team.has(g.id) || self.life.invited == g.id);
            let near = off(run.home, here) <= BRING_IN_M;
            // At the door while they gather: whoever comes along is its to
            // bring in.
            return (room && near && !done && run.leg() == Leg::Rally).then_some(Due::Walk);
        }
        if !matches!(soc.role, society::Role::Guard | society::Role::Runner) {
            return None;
        }
        let going = run.going(soc.me);
        let load = loot::free_slots(core) >= loot::MIN_FREE_SLOTS;
        if going && self.life.pack.is_none_or(|(of, _)| Some(of) != run.called) {
            self.life.pack = run.called.map(|of| (of, pack(core)));
        }
        match run.leg() {
            Leg::Over => None,
            Leg::Rally => {
                let armed = self.loadout.on_belt(core, Role::Melee).is_some()
                    || self.shooter(core).0.is_some();
                let fit = pct(core.hp, core.hp_max.max(1)) >= JOIN_HP_PCT;
                let set = self.senses.society.founded && armed && fit && load;
                (set && off(run.home, here) <= RUN_M).then_some(Due::Walk)
            }
            Leg::There if going && !run.spent(soc.me) => {
                let any = self.senses.loot.count > 0 || self.senses.loot_place.is_some();
                if !load || !any || self.loot.held(tick) {
                    notes.spent(soc.crew_no, soc.me);
                    Some(Due::Walk)
                } else if self.senses.hostile {
                    // As the offer has it: not with that about.
                    Some(Due::Walk)
                } else {
                    Some(Due::Loot)
                }
            }
            Leg::Out | Leg::There | Leg::Back => going.then_some(Due::Walk),
        }
    }

    /// At the place the crew shares out its crates, a player's way: they
    /// stand where they always stand there, and each goes to its own. What
    /// is in them, or gone from them, it finds there.
    pub(super) fn know_place(&mut self, core: &mut ClientCore, tick: u32) {
        let Some((soc, board)) = self.village() else {
            return;
        };
        let run = board.notes().run(soc.crew_no);
        if run.leg() != Leg::There || !run.going(soc.me) || self.life.knows == run.called {
            return;
        }
        self.life.knows = run.called;
        let gate_open = core.arc.gate_open();
        let (mine, of) = run.turn(soc.me);
        let (seed, island) = core.island();
        let k = usize::from(run.to.place).checked_sub(1 + island.haven.minor.len());
        let Some(mark) = k.and_then(|k| island.haven.marks.get(k)) else {
            return;
        };
        let crates = (0..)
            .map_while(|k| sim_core::landmark::anchor(mark, k))
            .skip(mine)
            .step_by(of);
        for (x, z, ..) in crates {
            let (cx, cz) = ((x / CELL_SIZE) as i32, (z / CELL_SIZE) as i32);
            let slot = island.cache.slot(seed, island.table, island.haven, cx, cz);
            if let Some(prize) = Prize::of(slot.occupant, gate_open) {
                self.loot.saw(Spot {
                    cx: cx as u16,
                    cz: cz as u16,
                    slot,
                    prize,
                    seen: tick,
                });
            }
        }
    }

    /// A loot run while the crew is at the place is a look round it.
    pub(super) fn crew_place(&self) -> Option<(u16, [f32; 2])> {
        let (soc, board) = self.village()?;
        let run = board.notes().run(soc.crew_no);
        (run.leg() == Leg::There && run.going(soc.me)).then_some((run.to.place, run.to.at))
    }

    /// A goal of it is over (`end_goal`).
    pub(super) fn crew_goal_over(&mut self, goal: Goal, outcome: Outcome, tick: u32) {
        let shared = self.life.sharing.take().is_some();
        if !matches!(goal, Goal::Loot | Goal::GroupRun) {
            return;
        }
        let Some((soc, board)) = self.village() else {
            return;
        };
        let notes = board.notes();
        let run = notes.run(soc.crew_no);
        if goal == Goal::Loot {
            if run.leg() == Leg::There && run.going(soc.me) {
                notes.spent(soc.crew_no, soc.me);
            }
            // The village hears of a place somebody has been through.
            let here = self.tracks.own().map(|o| [o.pos[0], o.pos[2]]);
            if let (Some(here), Some(haven)) = (here, &self.haven) {
                loot::places(haven)
                    .filter(|&(_, at)| off(at, here) <= LOOTED_M)
                    .for_each(|(place, _)| notes.loot(place, tick));
            }
        } else if run.leg() == Leg::Rally && matches!(outcome, Outcome::Failed(_)) {
            // No way there from here: from somewhere else, in a while.
            self.life.lost = Some(tick);
        } else if !soc.founder() && (shared || matches!(outcome, Outcome::Failed(_))) {
            self.life.quit = run.called;
            self.memory.abroad.company = None;
            notes.off(soc.crew_no, soc.me, tick);
        }
    }

    /// It died: the run goes on without it.
    pub(super) fn crew_died(&mut self, tick: u32) {
        if let Some((soc, board)) = self.village() {
            let notes = board.notes();
            if notes.run(soc.crew_no).going(soc.me) {
                self.life.quit = notes.run(soc.crew_no).called;
                notes.off(soc.crew_no, soc.me, tick);
            }
        }
    }

    /// A run with the crew (`Goal::GroupRun`): to the meeting place, out
    /// together, about the place while the others are at it, and home with a
    /// share for whoever came along. The founder's part is the invite.
    pub(super) fn group_run(
        &mut self,
        core: &mut ClientCore,
        body: &EntityState,
        tick: u32,
    ) -> Intent {
        self.stats.phase = Phase::Following;
        let Some((soc, board)) = self.village() else {
            self.end_goal(tick, Outcome::Failed(Why::NotFound));
            return Intent::IDLE;
        };
        let run = board.notes().run(soc.crew_no);
        if !run.on() || (self.life.quit == run.called && self.life.sharing.is_none()) {
            self.end_goal(tick, Outcome::Done);
            return Intent::IDLE;
        }
        let here = at(body);
        if soc.founder() {
            return self.bring_in(core, body, &run, tick);
        }
        if let Some((item, units, from)) = self.life.sharing {
            let to = run.guest().filter(|g| g.trusted).and_then(|g| {
                let (at, seen) = self.mate_at(g.id, tick)?;
                Some((g.id, at, seen))
            });
            if to.is_none() || tick.wrapping_sub(from) >= SHARE_TICKS {
                self.end_goal(tick, Outcome::Done);
                return Intent::IDLE;
            }
            return self.hand_to(core, body, to, Handing::Share(item, units), tick);
        }
        let look = |to: [f32; 2]| Intent {
            look: Look::Point([
                to[0],
                body.qy as f32 * POS_Y_Q + tracks::eye_m(false),
                to[1],
            ]),
            ..Intent::IDLE
        };
        let (to, stop) = match run.leg() {
            Leg::Rally => {
                // A place each, in a ring.
                let [ux, uz] = society::PATROL_POSTS[usize::from(soc.me) % 6];
                let stand = [run.home[0] + ux * STAND_M, run.home[1] + uz * STAND_M];
                (stand, 1.5)
            }
            Leg::There if self.memory.abroad.company == Some(Due::Loot) => {
                self.end_goal(tick, Outcome::Done);
                return Intent::IDLE;
            }
            Leg::Out | Leg::There => (run.to.at, loot::PLACE_NEAR_M),
            Leg::Back | Leg::Over => (run.home, company::RALLY_M * 0.5),
        };
        if let Some(last) = run.wait_for(soc.me, tick) {
            let since = *self.life.held.get_or_insert(tick);
            if tick.wrapping_sub(since) < HOLD_TICKS {
                return look(last);
            }
        } else {
            self.life.held = None;
        }
        let hurry = run.leg() != Leg::Rally || off(to, here) > society::GATHER_HURRY_M;
        match gate::walk(core, body, &mut self.route, to, stop, hurry, tick) {
            Some(Ok(intent)) => intent,
            // As near as it can get, and near enough.
            Some(Err(_)) if off(to, here) <= company::RALLY_M => self.run_stop(core, &run, tick),
            Some(Err(why)) => {
                self.end_goal(tick, Outcome::Failed(why));
                Intent::IDLE
            }
            None => self.run_stop(core, &run, tick),
        }
    }

    /// At the end of a leg: at ease, or home and done but for the share.
    fn run_stop(&mut self, core: &ClientCore, run: &Run, tick: u32) -> Intent {
        if run.leg() != Leg::Back {
            return Intent::IDLE;
        }
        let near = run.guest().filter(|g| g.trusted).filter(|g| {
            let own = self.tracks.own().map(|o| [o.pos[0], o.pos[2]]);
            own.zip(self.mate_at(g.id, tick))
                .is_some_and(|(me, (p, _))| off(me, [p[0], p[2]]) <= SHARE_M)
        });
        let brought = self
            .life
            .pack
            .filter(|(of, _)| Some(*of) == run.called)
            .and_then(|(_, before)| {
                let max = |item: u16| core.catalog.row(usize::from(item)).stack_max;
                company::share(&before, &pack(core), max)
            });
        let turn = near.is_some()
            && self
                .village()
                .is_some_and(|(soc, board)| board.notes().speak(soc.crew_no, tick));
        if turn {
            self.crew_says(Cue::Bye, tick);
        }
        if let (Some(_), Some((item, units))) = (near, brought) {
            self.life.sharing = Some((item, units, tick));
            self.hand = Hand::default();
            return Intent::IDLE;
        }
        // Home, with nothing to hand to anybody.
        self.life.sharing = Some((0, 0, tick));
        self.end_goal(tick, Outcome::Done);
        Intent::IDLE
    }

    /// The founder walks up to whoever is coming and asks them onto the team.
    fn bring_in(
        &mut self,
        core: &mut ClientCore,
        body: &EntityState,
        run: &Run,
        tick: u32,
    ) -> Intent {
        // At the door until they have answered, and then up to them.
        let guest = run.guest();
        let done = guest.is_some_and(|g| self.life.invited == g.id || core.team().has(g.id));
        if done || run.leg() != Leg::Rally {
            // The invite goes out before the goal that sent it is let go.
            if self.outbox.is_none() || run.leg() != Leg::Rally {
                self.end_goal(tick, Outcome::Done);
            }
            return Intent::IDLE;
        }
        let there = guest.and_then(|g| Some((g.id, self.sighted(core, g.id)?)));
        let (id, to) = there.unwrap_or((0, run.home));
        let stop = INVITE_REACH_M - 0.5;
        match gate::walk(core, body, &mut self.route, to, stop, true, tick) {
            Some(Ok(intent)) => intent,
            Some(Err(why)) => {
                self.life.invited = guest.map_or(0, |g| g.id);
                self.end_goal(tick, Outcome::Failed(why));
                Intent::IDLE
            }
            None => {
                let invite =
                    |b: &mut [u8]| protocol::encode_action_team(protocol::TEAM_OP_INVITE, id, b);
                if id != 0 && self.queue(invite) {
                    self.life.invited = id;
                }
                Intent::IDLE
            }
        }
    }

    // --- what it says ---

    fn cue(&self, cue: Cue, tick: u32, with: &[&str]) -> Option<protocol::ChatText> {
        voices::line(self.lines, cue, tick / TICK_HZ, with)
    }

    /// An answer, or a word with no turn to wait for: said in the crew's
    /// voice, over anything of its own still waiting.
    fn crew_says(&mut self, cue: Cue, tick: u32) {
        let line = self.cue(cue, tick, &[]).filter(|_| self.neighbour);
        if let Some(line) = line {
            self.say_line = Some(line.into());
            self.say_to = Channel::Local;
        }
    }

    /// What it says of its own accord, if it is the crew's turn and nobody
    /// near is talking.
    fn crew_voice(
        &mut self,
        core: &ClientCore,
        notes: &Notes,
        soc: Society,
        run: &Run,
        here: [f32; 2],
        tick: u32,
    ) {
        let talking =
            |at: Option<u32>| at.is_some_and(|at| tick.wrapping_sub(at) < voices::TALKING_TICKS);
        if !self.neighbour || self.say_line.is_some() || talking(self.life.talked) {
            return;
        }
        let crew = soc.crew_no;
        // To the island: once in a long while.
        if !talking(self.life.global) {
            let gate = claim::opening(core)
                .filter(|_| self.lines.is_some_and(|l| !l.own(Cue::Gate).is_empty()))
                .is_some_and(|at| notes.tell_gate(at, tick));
            let taunt = std::mem::take(&mut self.life.rival)
                && !gate
                && self.lines.is_some_and(|l| !l.own(Cue::Taunt).is_empty())
                && notes.taunt(tick);
            let cue = match (gate, taunt) {
                (true, _) => Some(Cue::Gate),
                (_, true) => Some(Cue::Taunt),
                _ => None,
            };
            if let Some(line) = cue.and_then(|c| self.cue(c, tick, &[])) {
                self.say_line = Some(line.into());
                self.say_to = Channel::Global;
                return;
            }
        }
        if std::mem::take(&mut self.life.thank) {
            if notes.speak(crew, tick) {
                self.crew_says(Cue::Thanks, tick);
            }
            return;
        }
        // The nearest person up, quiet and in talking reach.
        let quiet = |t: &tracks::Track| {
            ![t.last_swing, t.last_shot]
                .into_iter()
                .flatten()
                .any(|a| tick.wrapping_sub(a) < society::WARD_FOUGHT_TICKS)
                || t.bare
        };
        let nearest = self
            .tracks
            .seen()
            .filter(|t| {
                t.species == Species::Player
                    && t.visible
                    && t.active()
                    && !t.wounded
                    && !core.is_agent(t.id)
                    && !self.kin.is_kin(t.id)
                    && quiet(t)
            })
            .map(|t| (off([t.pos[0], t.pos[2]], here), t))
            .filter(|(d, _)| *d <= ASK_M)
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((d, t)) = nearest else {
            return;
        };
        let key = company::who(core, t.id);
        let met = off(run.home, here) <= company::RALLY_M && run.leg() == Leg::Rally;
        let n = run.count(tick);
        if met && n >= company::GO_LEAST && notes.ask(crew, t.id, key, tick) {
            let n = voices::count(n);
            let place = place_name(core, run.to.place);
            if let Some(line) = place.and_then(|p| self.cue(Cue::Ask, tick, &[n, p])) {
                notes.greet(key, tick);
                notes.spoken(crew, tick);
                self.say_line = Some(line.into());
                self.say_to = Channel::Local;
            }
            return;
        }
        // A visitor, at home; the guards have their own word for one armed.
        let Some(home) = self.patrol_centre() else {
            return;
        };
        let visiting = off([t.pos[0], t.pos[2]], home) <= society::WARD_M;
        let armed = self.armed_track(t) && !t.bare;
        if !visiting || armed || d > greet::HELLO_M || notes.greeted(key, tick) {
            return;
        }
        let struck = notes.recall(key).is_some_and(|k| k.struck > 0);
        // Somebody bare is told something of use instead (`agent::greet`).
        if (t.bare && !struck) || !notes.speak(crew, tick) {
            return;
        }
        notes.greet(key, tick);
        let priced = (!struck && self.memory.shop_stands)
            .then(|| self.price_line(core, tick))
            .flatten();
        match priced {
            Some(line) => {
                self.say_line = Some(line.into());
                self.say_to = Channel::Local;
            }
            None if struck => self.crew_says(Cue::Again, tick),
            None => self.crew_says(Cue::Greet, tick),
        }
    }

    /// What the crew's shop asks for one of its wares.
    fn price_line(&self, core: &ClientCore, tick: u32) -> Option<protocol::ChatText> {
        use crate::agent::shop;
        let ware = shop::WARES[(tick / TICK_HZ) as usize % shop::WARES.len()];
        let item = crate::agent::build::item_named(core, ware)?;
        let (lot, junk) = shop::price(core, item)?;
        let (mut a, mut b) = ([0; 5], [0; 5]);
        self.cue(
            Cue::Price,
            tick,
            &[digits(lot, &mut a), ware, digits(junk, &mut b)],
        )
    }

    /// Somebody armed inside the ward: told once, and given
    /// [`voices::WARNING_TICKS`] to put it away or go. `None` when the
    /// talking is over. One who has swung or shot, or has the guard in their
    /// sights, gets no warning; nor does another agent, who would not hear
    /// it.
    pub(super) fn warn(
        &mut self,
        core: &mut ClientCore,
        body: &EntityState,
        id: u32,
        tick: u32,
    ) -> Option<Intent> {
        let (soc, board) = self.village().filter(|_| self.neighbour)?;
        let t = *self.tracks.get(id)?;
        let fought = [t.last_swing, t.last_shot]
            .into_iter()
            .flatten()
            .any(|a| tick.wrapping_sub(a) < society::WARD_FOUGHT_TICKS);
        if t.species != Species::Player || core.is_agent(id) || fought || t.aiming_at_me {
            return None;
        }
        let key = company::who(core, id);
        let to = [t.pos[0], t.pos[2]];
        let face = Intent {
            look: Look::Body {
                id,
                part: sim_core::collide::Part::Head.bits(),
            },
            ..Intent::IDLE
        };
        let told = board.notes().warned(key, tick);
        if let Some(ago) = told {
            return (ago < voices::WARNING_TICKS).then_some(face);
        }
        // Near enough to be heard.
        if off(to, at(body)) > WARN_M {
            return gate::walk(core, body, &mut self.route, to, WARN_M - 2.0, true, tick)?.ok();
        }
        let notes = board.notes();
        if notes.warn(key, tick) {
            notes.greet(key, tick);
            notes.spoken(soc.crew_no, tick);
            self.crew_says(Cue::Warn, tick);
        }
        Some(face)
    }

    // --- what it hears and remembers ---

    /// A chat line, as the crew hears it: the answer to its question, or
    /// somebody asking to come.
    pub(super) fn crew_hears(
        &mut self,
        core: &ClientCore,
        from: u32,
        channel: Channel,
        text: &[u8],
        tick: u32,
    ) {
        let Some((soc, board)) = self.village().filter(|_| from != 0) else {
            return;
        };
        if from == core.player_id || self.kin.is_kin(from) {
            return;
        }
        if core.is_agent(from) {
            self.life.rival |= channel == Channel::Global && soc.founder();
            return;
        }
        let Some(here) = self.tracks.own().map(|o| [o.pos[0], o.pos[2]]) else {
            return;
        };
        // Local chat carries no farther than that: heard, they are by.
        let spot = self
            .tracks
            .get(from)
            .filter(|t| t.active() && tick.wrapping_sub(t.last_seen) < FOLLOW_SEEN_TICKS)
            .map(|t| [t.pos[0], t.pos[2]])
            .or_else(|| (channel == Channel::Local).then_some(here));
        let near = spot.is_some_and(|p| off(p, here) <= HEAR_M);
        if channel == Channel::Global {
            self.life.global = Some(tick);
        }
        if near || channel == Channel::Local {
            self.life.talked = Some(tick);
        }
        let Some(spot) = spot.filter(|_| near && channel != Channel::Team && self.neighbour) else {
            return;
        };
        let notes = board.notes();
        let crew = soc.crew_no;
        let key = company::who(core, from);
        let answers = notes.run(crew).answering(from, tick);
        let asks = asks_to_team(text);
        if company::says_no(text) {
            notes.no(crew, from, tick);
            return;
        }
        if !(asks || answers && company::says_yes(text)) {
            return;
        }
        let run = notes.run(crew);
        let by = off(spot, run.home) <= company::RALLY_M + ASK_M;
        let cue = if by && notes.yes(crew, from, key, spot, tick) {
            Cue::Welcome
        } else if run.guest().is_none()
            && notes.recall(key).is_none_or(|k| k.struck == 0)
            && self
                .patrol_centre()
                .is_some_and(|h| off(here, h) <= society::WARD_M)
            && notes.speak(crew, tick)
        {
            Cue::Chair
        } else {
            return;
        };
        notes.spoken(crew, tick);
        notes.greet(key, tick);
        self.crew_says(cue, tick);
    }

    /// `id` struck this body, or its base: the crew is told.
    pub(super) fn struck_by(&self, core: &ClientCore, id: u32, tick: u32) {
        let Some((_, board)) = self.village() else {
            return;
        };
        if id != 0
            && Species::of(id) == Species::Player
            && !core.is_agent(id)
            && !self.kin.is_kin(id)
        {
            board.notes().struck(company::who(core, id), tick);
        }
    }

    /// `id` did this body a good turn.
    pub(super) fn helped_by(&mut self, core: &ClientCore, id: u32, tick: u32) {
        if let Some((_, board)) = self.village() {
            self.good_turn(core, board.notes(), id, tick);
        }
    }

    fn good_turn(&mut self, core: &ClientCore, notes: &Notes, id: u32, tick: u32) {
        if id != 0 && id != core.player_id && !core.is_agent(id) && !self.kin.is_kin(id) {
            self.life.thank |= notes.helped(company::who(core, id), tick);
        }
    }

    /// Once a second: who strikes at whoever it is fighting, or, for a crew
    /// that waits for the convoys, at the beasts; and who has had their
    /// hello from a crewmate.
    fn watch_people(&mut self, core: &ClientCore, notes: &Notes, tick: u32) {
        // A first blow is felt before its swing is seen, and one from behind
        // before the eyes are round: whose it was, a moment later.
        if let (Some((when, away)), Some(own)) = (self.last_hurt, self.tracks.own()) {
            if tick.wrapping_sub(when) <= TICK_HZ {
                let toward = away.wrapping_add(1 << 15);
                let by = combat::striker(&self.tracks, &self.book, own.pos, toward, tick);
                self.struck_by(core, by.unwrap_or(0), tick);
            }
        }
        let foe = self
            .combat
            .foe()
            .and_then(|f| self.tracks.get(f.id))
            .copied();
        let ambush = self.goal() == Some(Goal::Ambush);
        let mut friends = [0u32; 4];
        let mut n = 0;
        for t in self.tracks.recent(tick, TICK_HZ) {
            if t.species != Species::Player || !t.visible || core.is_agent(t.id) {
                continue;
            }
            if t.bare && notes.greeted(company::who(core, t.id), tick) {
                self.greet.met(t.id, tick);
            }
            let with = foe
                .is_some_and(|f| f.id != t.id && struck_at(t, &self.book, f.pos, f.crouched, tick))
                || (ambush
                    && foe.is_none_or(|f| f.id != t.id)
                    && convoy::raids(t, &self.tracks, &self.book, tick));
            if with && n < friends.len() {
                friends[n] = t.id;
                n += 1;
            }
        }
        for id in &friends[..n] {
            self.good_turn(core, notes, *id, tick);
        }
    }

    /// A hello said by it: the crew's for that person, this hour.
    pub(super) fn crew_greeted(&self, core: &ClientCore, id: u32, tick: u32) {
        if let Some((soc, board)) = self.village() {
            let notes = board.notes();
            notes.greet(company::who(core, id), tick);
            notes.spoken(soc.crew_no, tick);
        }
    }

    /// The village's one line to the island in a long while is this body's
    /// to say now. A loner has only itself to keep quiet for.
    pub(super) fn may_tell(&self, tick: u32) -> bool {
        self.village()
            .is_none_or(|(_, board)| board.notes().tell(tick))
    }

    /// It answered somebody on global chat.
    pub(super) fn crew_told(&self, tick: u32) {
        if let Some((_, board)) = self.village() {
            board.notes().telling(tick);
        }
    }
}

fn digits(n: u16, out: &mut [u8; 5]) -> &str {
    let (mut n, mut i) = (n, out.len());
    loop {
        i -= 1;
        out[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    std::str::from_utf8(&out[i..]).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_called_what_the_map_calls_it() {
        for m in sim_core::terrain::haven(20260731).marks.iter() {
            let map = sim_core::landmark::name(m.kind).trim_start_matches("The ");
            for vault in [false, true] {
                let said = called(m.kind, vault);
                assert!(said.ends_with(map), "{said} is {map}");
                let line = voices::line(None, Cue::Ask, 0, &["Seven", said]);
                assert!(line.is_some_and(|l| l.as_bytes().len() <= voices::LINE_MAX));
            }
        }
        let mut a = [0; 5];
        assert_eq!(digits(0, &mut a), "0");
        assert_eq!(digits(65535, &mut a), "65535");
        assert_eq!(digits(40, &mut a), "40");
    }
}
