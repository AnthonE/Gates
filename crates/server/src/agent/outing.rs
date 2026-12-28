//! The playbook's turns that the island itself calls: in and shut the door
//! while a stray is about or THE SEVERED GATE has minutes to run, and out
//! for a convoy or for something everybody was told of. The body works out
//! what it could make and whose turn it is (`agent::convoy`, `agent::claim`);
//! here is only when to go, off what it told the mind. And out of the
//! attack helicopter's sight ([`heli`]).

use crate::agent::claim::VAULT;
use crate::agent::convoy::Side;
use crate::agent::society::Role;
use crate::mind::{pct, Goal, Name, Outcome, Summary};

/// A guard this hurt goes in with the rest: a stray bites twice for what is
/// left of it.
const GUARD_OUT_HP_PCT: u32 = 60;
/// The least food and water it goes out on: a quarter of an hour, which is
/// the longest of these, takes an eighth of a whole body's water.
const OUT_METER_PCT: u32 = 25;
/// ...and on its crew's run, there and back in half that: what the playbook
/// breaks off to eat at once it is under way.
const RUN_METER_PCT: u32 = crate::mind::SCRIPTED_HOST_OUT_PCT;

/// In the Verdigris, a body whose meter reads this or whose health is under
/// that has had enough of it.
const GREEN_OUT_PCT: u8 = 60;
const GREEN_OUT_HP_PCT: u32 = 60;

/// The attack helicopter sees a body this far off (`content/mobs.toml`,
/// `[heli]`'s `detect_m`).
pub const HELI_SEES_M: f32 = 130.0;
/// It flies this many metres to a running body's one.
const HELI_PACE: f32 = 4.0;
/// ...and comes this much nearer while the body thinks and minds its doors.
const HELI_SLACK_M: f32 = 60.0;
/// A home further off than this is not run for.
const HELI_HOME_M: f32 = 150.0;
/// In already, a body stays in with it this near: out at its work it would
/// be called straight back.
const HELI_STAY_M: f32 = 400.0;
/// Its gun and its clothes come off with it still this far away: a move or
/// two a second, at 22 m/s.
const HELI_BARE_M: f32 = 300.0;

/// What a body does about the attack helicopter, which hunts whoever has a
/// gun on the belt or more than two pieces of clothing on, and which nothing
/// it carries can hurt (`sim_core::heli`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cover {
    /// Home and the door shut: a wall stops its rounds.
    Home,
    /// No home to run to: off with what it hunts for, until it has gone.
    Bare,
}

/// Near enough to see a body by the time it has done anything about it.
pub fn overhead(off: f32) -> bool {
    off <= HELI_SEES_M + HELI_SLACK_M
}

/// What to do about one `off` metres away and coming nearer (`nearing`),
/// with home `home` metres off (`None`: none to go to), or under a roof
/// (`sheltered`) already.
pub fn cover(off: f32, nearing: bool, home: Option<f32>, sheltered: bool) -> Option<Cover> {
    let here = overhead(off);
    if sheltered {
        return (off <= HELI_STAY_M).then_some(Cover::Home);
    }
    let due = |m: f32| here || (nearing && off <= m);
    match home.filter(|&m| m <= HELI_HOME_M) {
        Some(m) => due(HELI_SEES_M + HELI_SLACK_M + HELI_PACE * m).then_some(Cover::Home),
        None => due(HELI_BARE_M).then_some(Cover::Bare),
    }
}

/// What its crew's run (`agent::company`) asks of this body now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    /// To the meeting place, along with them, or home.
    Walk,
    /// At the place: what is there to take.
    Loot,
}

/// What the island is doing round this body, for the playbook.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Abroad {
    /// Its side in the convoys (`agent::convoy`).
    pub side: Option<Side>,
    /// The announced thing it is this body's turn to go for, and time to.
    pub claim: Option<Name>,
    /// A stray is about its home, or near enough to hear its hammer.
    pub stray_home: bool,
    pub stray_near: bool,
    /// The attack helicopter is coming by and would hunt it: what it does
    /// about that, and how far off it is, metres.
    pub heli: Option<(Cover, u16)>,
    /// It stands in the Verdigris, or its home does.
    pub green: bool,
    pub home_green: bool,
    /// Walls round it.
    pub indoors: bool,
    /// Walls round it and a roof over it: out of the helicopter's sight.
    pub sheltered: bool,
    /// THE SEVERED GATE opens within minutes.
    pub last_minutes: bool,
    /// Its part in its crew's run, while there is one.
    pub company: Option<Due>,
}

/// In, and the door shut, and there until it is over.
fn inside(s: &Summary, why: &'static str) -> Option<(Goal, &'static str)> {
    if s.offers(Goal::GoHome) {
        return Some((Goal::GoHome, why));
    }
    s.abroad.indoors.then_some((Goal::Wait, why))
}

/// A stray at home: everybody in but a guard with the health to meet it,
/// whose patrol it is.
pub fn stray(s: &Summary) -> Option<(Goal, &'static str)> {
    let guard = s.society.set && s.society.role == Role::Guard;
    if !s.abroad.stray_home || (guard && pct(s.hp, s.hp_max) >= GUARD_OUT_HP_PCT) {
        return None;
    }
    inside(s, "scripted: a stray at the door, staying in")
}

/// The attack helicopter about and home near: in, a guard too, and there
/// until it has gone. What it is at indoors it goes on with.
pub fn heli(s: &Summary) -> Option<(Goal, &'static str)> {
    if !matches!(s.abroad.heli, Some((Cover::Home, _))) {
        return None;
    }
    let at_it = |g| matches!(g, Goal::Craft(_) | Goal::Stash | Goal::Deliver);
    let on = s
        .current
        .map(|c| c.goal)
        .filter(|&g| at_it(g) && s.offers(g));
    let goal = if !s.abroad.sheltered {
        Some(Goal::GoHome).filter(|&g| s.offers(g))
    } else if s.abroad.indoors {
        on.or(Some(Goal::Wait))
    } else {
        // A card room or a lab: nowhere to sit it out, and out of its sight
        // whatever it is at in there.
        None
    };
    goal.map(|g| (g, "scripted: the helicopter is about, staying in"))
}

/// It is overhead, with no time for anything else first.
pub fn heli_here(s: &Summary) -> bool {
    s.abroad
        .heli
        .is_some_and(|(_, off)| overhead(f32::from(off)))
}

/// The Verdigris costs a body health past 45 % of its meter, and this far
/// gone, or hurt with it, it leaves: home if that is clear of it, else by a
/// fire, which it puts down clear of the green (`oven::out_of_verdigris`),
/// and once on that walk it goes on with it.
pub fn green(s: &Summary) -> Option<(Goal, &'static str)> {
    let c = &s.condition;
    let enough = c.fel_pct >= GREEN_OUT_PCT || pct(s.hp, s.hp_max) < GREEN_OUT_HP_PCT;
    let leaving = s.current.is_some_and(|c| c.goal == Goal::Warm);
    if !s.abroad.green || !(leaving || (c.fel_hurting && enough)) {
        return None;
    }
    let home = !leaving && !s.abroad.home_green;
    [(Goal::GoHome, home), (Goal::Warm, true), (Goal::Meet, true)]
        .into_iter()
        .find(|&(g, fit)| fit && s.offers(g))
        .map(|(g, _)| (g, "scripted: out of the Verdigris"))
}

/// The Gate's last minutes: a founder and its farmers go in before the
/// strays come out. The guards walk their ring, and a loner may be at a
/// vault ([`out`]).
pub fn last_minutes(s: &Summary) -> Option<(Goal, &'static str)> {
    let homebody = matches!(s.society.role, Role::Founder | Role::Farmer);
    if !s.abroad.last_minutes || !s.society.set || !homebody {
        return None;
    }
    inside(
        s,
        "society: the Gate is about to open, in and the door shut",
    )
}

/// Out: a convoy for a body that takes a side in them, or a crate, the
/// coffer, a star or a vault that is its turn; fed and watered, and with
/// nobody at home to see to.
pub fn out(s: &Summary) -> Option<(Goal, &'static str)> {
    if s.society.intruders.count > 0 || s.abroad.stray_home {
        return None;
    }
    // It waited at a vault and the Gate has opened it.
    let opened = s.last.is_some_and(|r| {
        matches!(r.goal, Goal::Claim(n) if n.as_str() == VAULT) && r.outcome == Outcome::Done
    });
    if opened && s.offers(Goal::Loot) {
        return Some((Goal::Loot, "scripted: the vault is open"));
    }
    if s.abroad.company == Some(Due::Loot) && s.offers(Goal::Loot) {
        return Some((Goal::Loot, "society: what this place has, with the crew"));
    }
    let run = s.abroad.company.is_some() && s.offers(Goal::GroupRun);
    let (goal, why) = match (s.abroad.side, s.abroad.claim) {
        _ if run => (Goal::GroupRun, "society: out with the crew"),
        (Some(Side::Escort), _) if s.offers(Goal::Escort) => {
            (Goal::Escort, "scripted: walking the convoy in")
        }
        (Some(Side::Ambush), _) if s.offers(Goal::Ambush) => {
            (Goal::Ambush, "scripted: waiting for the convoy")
        }
        (_, Some(name)) => (Goal::Claim(name), "scripted: everybody was told, I am near"),
        _ => return None,
    };
    let least = pct(s.food, s.food_max).min(pct(s.water, s.water_max));
    let going = if run {
        under_way(s)
    } else {
        s.current.is_some_and(|c| c.goal == goal)
    };
    let enough = if run { RUN_METER_PCT } else { OUT_METER_PCT };
    (s.offers(goal) && (going || least >= enough)).then_some((goal, why))
}

/// It is out for one now.
pub fn under_way(s: &Summary) -> bool {
    let on = |g| {
        matches!(
            g,
            Goal::Escort | Goal::Ambush | Goal::Claim(_) | Goal::GroupRun
        ) || (g == Goal::Loot && s.abroad.company.is_some())
    };
    s.current.is_some_and(|c| on(c.goal))
        // Between its legs, too.
        || (s.abroad.company.is_some() && s.last.is_some_and(|r| on(r.goal)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mind::{Scripted, Sighting};

    fn summary(role: Role) -> Summary {
        let mut s = Summary::EMPTY;
        (s.hp, s.hp_max) = (100, 100);
        (s.food, s.food_max, s.water, s.water_max) = (100, 100, 100, 100);
        (s.society.set, s.society.role) = (true, role);
        s.offer(Goal::Wait);
        s
    }

    /// A stray at the door sends a farmer in and keeps it there; a guard
    /// meets it until it is hurt.
    #[test]
    fn a_stray_at_home_sends_all_in_but_a_fit_guard() {
        for (role, hp, goes) in [
            (Role::Farmer, 100, true),
            (Role::Founder, 100, true),
            (Role::Guard, 100, false),
            (Role::Guard, 50, true),
        ] {
            let mut s = summary(role);
            s.hp = hp;
            assert_eq!(stray(&s), None, "no stray");
            s.abroad.stray_home = true;
            assert_eq!(stray(&s), None, "no home to go to");
            s.offer(Goal::GoHome);
            assert_eq!(stray(&s).map(|p| p.0), goes.then_some(Goal::GoHome));
            s.withdraw(Goal::GoHome);
            s.abroad.indoors = true;
            assert_eq!(stray(&s).map(|p| p.0), goes.then_some(Goal::Wait));
        }
    }

    /// The helicopter sends everyone home in time, a guard too; one with no
    /// home near is told to look like nobody. Too far off to matter, neither.
    #[test]
    fn the_helicopter_sends_everyone_in() {
        assert_eq!(cover(500.0, true, Some(20.0), false), None);
        assert_eq!(cover(260.0, true, Some(20.0), false), Some(Cover::Home));
        assert_eq!(cover(260.0, false, Some(20.0), false), None, "going away");
        assert_eq!(cover(150.0, false, Some(20.0), false), Some(Cover::Home));
        assert_eq!(cover(460.0, true, None, true), None, "in already, far off");
        assert_eq!(
            cover(260.0, false, None, true),
            Some(Cover::Home),
            "in already, and it would be called straight back from its work"
        );
        assert_eq!(cover(260.0, true, None, false), Some(Cover::Bare));
        assert_eq!(cover(260.0, true, Some(400.0), false), Some(Cover::Bare));
        assert_eq!(cover(400.0, true, Some(400.0), false), None);
        for role in [Role::Farmer, Role::Founder, Role::Guard, Role::Runner] {
            let mut s = summary(role);
            s.offer(Goal::GoHome);
            s.offer(Goal::Stash);
            assert_eq!(heli(&s), None);
            s.abroad.heli = Some((Cover::Bare, 200));
            assert_eq!(heli(&s), None, "nowhere to go");
            s.abroad.heli = Some((Cover::Home, 200));
            assert_eq!(heli(&s).map(|p| p.0), Some(Goal::GoHome), "{role:?}");
            // Hurt and cold, a fire in the open is no place to be.
            s.offer(Goal::Warm);
            (s.hp, s.condition.cold_hurting) = (20, true);
            assert_eq!(Scripted::default().pick(&s).0, Goal::GoHome);
            s.withdraw(Goal::GoHome);
            s.abroad.indoors = true;
            assert_eq!(heli(&s), None, "on its plot, and no roof on it");
            s.abroad.sheltered = true;
            assert_eq!(heli(&s).map(|p| p.0), Some(Goal::Wait));
            s.abroad.indoors = false;
            assert_eq!(heli(&s), None, "in a card room");
            s.abroad.indoors = true;
            s.current = Some(crate::mind::Report {
                goal: Goal::Stash,
                outcome: Outcome::Running,
                gained: 0,
                secs: 0,
                by: crate::mind::By::Mind,
            });
            assert_eq!(heli(&s).map(|p| p.0), Some(Goal::Stash));
        }
    }

    /// Out of the Verdigris once it has cost enough, and not before: a short
    /// look round for what lies in it is worth a little of the meter.
    #[test]
    fn a_body_leaves_the_verdigris_before_it_kills() {
        let mut s = summary(Role::Farmer);
        s.offer(Goal::GoHome);
        (s.condition.fel_pct, s.condition.fel_hurting) = (50, true);
        assert_eq!(green(&s), None, "out of it already");
        s.abroad.green = true;
        assert_eq!(green(&s), None, "a while yet");
        s.hp = 50;
        assert_eq!(green(&s).map(|p| p.0), Some(Goal::GoHome));
        (s.hp, s.condition.fel_pct) = (100, 60);
        assert_eq!(green(&s).map(|p| p.0), Some(Goal::GoHome));
        assert_eq!(Scripted::default().pick(&s).0, Goal::GoHome);
        // Home swallowed by it: out by a fire's walk, and on with that walk
        // though the way home is on offer again.
        s.abroad.home_green = true;
        assert_eq!(green(&s), None);
        s.offer(Goal::Warm);
        assert_eq!(green(&s).map(|p| p.0), Some(Goal::Warm));
        s.abroad.home_green = false;
        s.current = Some(crate::mind::Report {
            goal: Goal::Warm,
            outcome: Outcome::Running,
            gained: 0,
            secs: 5,
            by: crate::mind::By::Mind,
        });
        (s.hp, s.condition.fel_pct) = (100, 46);
        assert_eq!(green(&s).map(|p| p.0), Some(Goal::Warm));
        // Its place on the crown is worth it.
        s.crown.hold = true;
        assert_eq!(Scripted::default().pick(&s).0, Goal::Wait);
    }

    /// A teammate down is got up while there is time for it, and one told to
    /// stay put stays.
    #[test]
    fn the_helicopter_waits_for_a_teammate_and_a_word() {
        let mut s = summary(Role::Farmer);
        s.society.set = false;
        s.team.who_len = 1;
        for g in [Goal::GoHome, Goal::ReviveMate(1)] {
            s.offer(g);
        }
        s.abroad.heli = Some((Cover::Home, 600));
        assert_eq!(Scripted::default().pick(&s).0, Goal::ReviveMate(1));
        s.abroad.heli = Some((Cover::Home, 150));
        assert_eq!(Scripted::default().pick(&s).0, Goal::GoHome);
    }

    #[test]
    fn the_last_minutes_are_spent_in_but_by_the_guards() {
        for (role, goes) in [
            (Role::Farmer, true),
            (Role::Founder, true),
            (Role::Guard, false),
            (Role::Runner, false),
        ] {
            let mut s = summary(role);
            s.offer(Goal::GoHome);
            assert_eq!(last_minutes(&s), None);
            s.abroad.last_minutes = true;
            assert_eq!(last_minutes(&s).is_some(), goes, "{role:?}");
        }
    }

    /// A side is taken only by its own goal, never on an empty stomach, and
    /// never away from an intruder at home; what it was dealt is gone for
    /// the same way.
    #[test]
    fn it_goes_out_fed_for_its_own_side_or_its_own_crate() {
        let mut s = summary(Role::Guard);
        s.offer(Goal::Escort);
        s.offer(Goal::Ambush);
        assert_eq!(out(&s), None, "no side in it");
        s.abroad.side = Some(Side::Ambush);
        assert_eq!(out(&s).map(|p| p.0), Some(Goal::Ambush));
        s.food = 20;
        assert_eq!(out(&s), None, "hungry");
        s.current = Some(crate::mind::Report {
            goal: Goal::Ambush,
            outcome: crate::mind::Outcome::Running,
            gained: 0,
            secs: 0,
            by: crate::mind::By::Mind,
        });
        assert!(out(&s).is_some(), "out already, it sees it through");
        // A bush by the road is walked past, short of starving.
        s.offer(Goal::Forage);
        s.bushes.add(5.0, 0);
        assert_eq!(Scripted::default().pick(&s).0, Goal::Ambush);
        s.food = 5;
        assert_eq!(Scripted::default().pick(&s).0, Goal::Forage);
        s.society.intruders = Sighting::default();
        s.society.intruders.add(9.0, 0);
        assert_eq!(out(&s), None);

        let mut s = summary(Role::Runner);
        let name = Name::new(b"SUPPLY CRATE").unwrap();
        s.abroad.claim = Some(name);
        assert_eq!(out(&s), None, "not on offer");
        s.offer(Goal::Claim(name));
        assert_eq!(out(&s).map(|p| p.0), Some(Goal::Claim(name)));
    }

    /// Its crew's run is gone on fed, looted on the way, and seen through on
    /// what it set out with; and a stray at home comes before it.
    #[test]
    fn a_run_with_the_crew_is_seen_through() {
        let mut s = summary(Role::Guard);
        for g in [Goal::GroupRun, Goal::Loot, Goal::Forage] {
            s.offer(g);
        }
        assert_eq!(out(&s), None, "no run on");
        s.abroad.company = Some(Due::Walk);
        assert_eq!(out(&s).map(|p| p.0), Some(Goal::GroupRun));
        s.abroad.company = Some(Due::Loot);
        assert_eq!(out(&s).map(|p| p.0), Some(Goal::Loot));
        (s.food, s.bushes) = (18, Sighting::default());
        assert_eq!(out(&s).map(|p| p.0), Some(Goal::Loot));
        s.bushes.add(5.0, 0);
        assert_eq!(Scripted::default().pick(&s).0, Goal::Forage, "hungry first");
        s.last = Some(crate::mind::Report {
            goal: Goal::GroupRun,
            outcome: crate::mind::Outcome::Done,
            gained: 0,
            secs: 90,
            by: crate::mind::By::Mind,
        });
        assert_eq!(Scripted::default().pick(&s).0, Goal::Loot, "there already");
        s.abroad.stray_home = true;
        assert_eq!(out(&s), None);
    }
}
