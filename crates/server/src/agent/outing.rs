//! The playbook's turns that the island itself calls: in and shut the door
//! while a stray is about or THE SEVERED GATE has minutes to run, and out
//! for a convoy or for something everybody was told of. The body works out
//! what it could make and whose turn it is (`agent::convoy`, `agent::claim`);
//! here is only when to go, off what it told the mind.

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
    /// Walls round it.
    pub indoors: bool,
    /// THE SEVERED GATE opens within minutes.
    pub last_minutes: bool,
    /// Its part in its crew's run, while there is one.
    pub company: Option<Due>,
    /// The person along on it, who is on the team for that and gives no
    /// orders. Never leaves the agent, as no entity id does.
    pub guest: u32,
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
