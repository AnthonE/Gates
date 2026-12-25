//! What the island is told of and an agent may go for: a supply plane's
//! crate, one somebody called, the coffer counting on the ziggurat's summit,
//! a fallen star (`ClientCore::beacons`, the marks every map shows), and a
//! landmark's vault in the last minutes before THE SEVERED GATE opens it.
//!
//! A person stands off from a locked crate, near enough to have it and far
//! enough to see who else came. So does this: it waits [`WAIT_M`] out until
//! the thing opens, then walks up and empties it as any bag. It never forces
//! the coffer, and it fights only whoever fights it, unless its temperament
//! says otherwise.
//!
//! **People first.** The whole island hears of a crate, and dozens of agents
//! would bury it. So one in [`CRATE_SHARE`] is dealt each of them, the same
//! ones by every agent's own count (`greet::turn`), of a crew only its guards
//! and its runner go, and nobody whose time is a person's races that person
//! for it. A newcomer already standing at one is left to it.

use crate::agent::home::{hand_reaches, LOOT_TRIES, VERDICT_TICKS};
use crate::agent::intent::{yaw_toward, Intent, Look};
use crate::agent::lore::ClimbJob;
use crate::agent::news::{mark_name, mark_slot};
use crate::agent::route::Route;
use crate::agent::tracks::Tracks;
use crate::agent::{gate, greet, hands::Hands, home::Do};
use crate::mind::Why;
use client::ui::beacon;
use client_core::core::ClientCore;
use protocol::{EntityState, BAG_KIND_CRATE};
use sim_core::backpack::LOOT_REACH_M;
use sim_core::beacon::{BEACON_COFFER, BEACON_STAR};
use sim_core::limits::{MAX_BEACONS, TICK_HZ};
use sim_core::movement::{POS_XZ_Q, POS_Y_Q};
use sim_core::terrain::{Haven, Occupant};
use sim_core::works::WORK_COUNTDOWN;

/// One agent online in this many is dealt a crate or a star, and in this
/// many the coffer, which is a climb through the green.
pub const CRATE_SHARE: usize = 6;
pub const COFFER_SHARE: usize = 12;
/// How far it goes for one, metres.
pub const GO_M: f32 = 700.0;
/// The least health it sets out with, per cent.
pub const GO_HP_PCT: u32 = 60;
/// How far off it waits, and the same from a vault's door: the first things
/// out of it are not friendly.
pub const WAIT_M: f32 = 14.0;
pub const VAULT_WAIT_M: f32 = 25.0;
/// It sets out in time to be there this long before it opens, seconds.
const EARLY_S: f32 = 60.0;
const RUN_MPS: f32 = 3.5;
/// The climb from outside the green to the summit, seconds: it waits below
/// until this much and [`COFFER_STAND_S`] are left.
const CLIMB_S: f32 = 45.0;
const COFFER_STAND_S: f32 = 20.0;
/// Where on the pad it stands for the coffer, in the ziggurat's own metres.
pub const COFFER_PAD: (f32, f32) = (3.6, -3.6);
/// A crate open this long, or a star down this long, is somebody else's.
const STALE_S: f32 = 90.0;
/// A newcomer this near it has it, for this long once it is open.
const THEIRS_M: f32 = 8.0;
const THEIRS_TICKS: u32 = 20 * TICK_HZ;
/// The Gate opens in this many minutes or fewer: time to be at a vault, and
/// for everybody else to be in.
pub const LAST_MINUTES: u32 = 10;
/// The most one of these may take, seconds: the coffer's whole count.
pub const GOAL_SECS: u32 = 16 * 60;

/// A vault's name as a goal says it.
pub const VAULT: &str = "SEALED VAULT";

/// Something to go for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Prize {
    /// The mark's slot, `None` for a vault.
    slot: Option<usize>,
    pub at: [f32; 3],
    /// Seconds until it opens, negative once it has.
    pub opens: f32,
    /// This one and no other of its kind: a try at it is not repeated.
    pub key: u32,
}

impl Prize {
    pub fn name(&self) -> &'static str {
        self.slot.map_or(VAULT, mark_name)
    }

    fn is_coffer(&self) -> bool {
        self.slot == Some(BEACON_COFFER)
    }

    /// Whether to set out for it from `at` now: within reach, neither too
    /// early nor after everybody else has been.
    pub fn due(&self, at: [f32; 2]) -> bool {
        let d = (self.at[0] - at[0]).hypot(self.at[2] - at[1]);
        let climb = if self.is_coffer() { CLIMB_S } else { 0.0 };
        let way = d / RUN_MPS + climb;
        d <= GO_M
            && self.opens <= way + EARLY_S
            && way - self.opens.max(0.0) <= STALE_S
            && self.opens > -STALE_S
    }
}

/// The prize goals call `name`, while it is there to go for.
pub fn named(core: &ClientCore, at: [f32; 2], name: &str) -> Option<Prize> {
    if name == VAULT {
        return vault(core, at);
    }
    mark(core, mark_slot(name)?)
}

/// A mark on its map.
fn mark(core: &ClientCore, slot: usize) -> Option<Prize> {
    let now = core.server_tick_est();
    let b = core
        .beacons
        .get(slot)?
        .filter(|b| beacon::marked(slot, b, now))?;
    let (x, y, z) = b.beacon().pos();
    let from = if slot == BEACON_STAR {
        b.at
    } else {
        b.opens_at
    };
    Some(Prize {
        slot: Some(slot),
        at: [x, y, z],
        opens: ((f64::from(from) - now) / f64::from(TICK_HZ)) as f32,
        key: b.at,
    })
}

/// Every mark there is to go for.
pub fn marks(core: &ClientCore) -> impl Iterator<Item = Prize> + '_ {
    (0..MAX_BEACONS).filter_map(|slot| mark(core, slot))
}

/// The nearest landmark's vault, while the Gate that opens it is in its
/// last minutes.
fn vault(core: &ClientCore, at: [f32; 2]) -> Option<Prize> {
    let lights = opening(core)?;
    let (x, z) = vaults(core.haven()).min_by(|a, b| {
        let d = |p: &(f32, f32)| (p.0 - at[0]).hypot(p.1 - at[1]);
        d(a).total_cmp(&d(b))
    })?;
    Some(Prize {
        slot: None,
        at: [x, 0.0, z],
        opens: ((f64::from(lights) - core.server_tick_est()) / f64::from(TICK_HZ)) as f32,
        key: lights,
    })
}

/// When THE SEVERED GATE opens, once it is [`LAST_MINUTES`] off.
pub fn opening(core: &ClientCore) -> Option<u32> {
    let now = core.server_tick_est();
    core.arc
        .known()
        .find(|(_, w)| w.state == WORK_COUNTDOWN && w.def.act == sim_core::works::ACT_GATE)
        .map(|(_, w)| w.lights_at)
        .filter(|&at| f64::from(at) - now <= f64::from(LAST_MINUTES * 60 * TICK_HZ))
}

fn vaults(haven: &Haven) -> impl Iterator<Item = (f32, f32)> + '_ {
    haven.marks.iter().filter(|m| m.live).filter_map(|m| {
        (0..)
            .map_while(|k| sim_core::landmark::anchor(m, k))
            .find(|(.., o)| *o == Occupant::Vault)
            .map(|(x, z, ..)| (x, z))
    })
}

/// Whether `prize` is dealt to agent `me`. Alone or nearly, it is.
pub fn my_turn(core: &ClientCore, me: u32, prize: &Prize) -> bool {
    dealt(me, core.agents().count(), prize, |me| {
        greet::turn(me, core.agents(), prize.key, prize.name().as_bytes())
    })
}

fn dealt(me: u32, agents: usize, prize: &Prize, place: impl Fn(u32) -> usize) -> bool {
    let share = if prize.is_coffer() {
        COFFER_SHARE
    } else {
        CRATE_SHARE
    };
    place(me) < (agents / share).max(1)
}

/// One of them gone for.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClaimJob {
    climb: ClimbJob,
    /// The press that is out: when, and what was in hand.
    sent: Option<(u32, u32)>,
    tries: u8,
    /// Open since, as this body saw it.
    open: Option<u32>,
}

impl ClaimJob {
    pub fn loot_sent(&mut self, tick: u32, gained: u32) {
        self.sent = Some((tick, gained));
    }

    /// The next move. `spares` is whether a bare newcomer is let be.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        core: &mut ClientCore,
        body: &EntityState,
        route: &mut Route,
        hands: &Hands,
        tracks: &Tracks,
        prize: Option<Prize>,
        spares: bool,
        gained: u32,
        tick: u32,
    ) -> Do {
        let over = if gained > 0 {
            Do::Done
        } else {
            Do::Fail(Why::NotFound)
        };
        let Some(prize) = prize else {
            return over;
        };
        let (x, z) = (body.qx as f32 * POS_XZ_Q, body.qz as f32 * POS_XZ_Q);
        let [px, py, pz] = prize.at;
        let d = (px - x).hypot(pz - z);
        let watch = Intent {
            look: Look::Point([px, py.max(body.qy as f32 * POS_Y_Q) + 0.5, pz]),
            ..Intent::IDLE
        };
        // A vault is waited at; what comes out of it is a loot run's.
        if prize.slot.is_none() && (prize.opens <= 0.0 || core.arc.gate_open()) {
            return Do::Done;
        }
        if prize.is_coffer() {
            let early = prize.opens > CLIMB_S + COFFER_STAND_S;
            match self
                .climb
                .step(core, body, route, COFFER_PAD, early, true, tick)
            {
                Some(Ok(intent)) => return Do::Go(intent),
                Some(Err(why)) => return Do::Fail(why),
                None => {}
            }
        }
        let opened = prize
            .slot
            .and_then(|slot| core.beacons[slot])
            .is_some_and(|b| b.open || prize.slot == Some(BEACON_STAR));
        let bag = opened.then(|| bag_at(core, px, pz)).flatten();
        let reach = LOOT_REACH_M - 0.5;
        if !opened || (bag.is_none() && d > WAIT_M) {
            if prize.is_coffer() {
                return Do::Go(watch);
            }
            let out = if prize.slot.is_none() {
                VAULT_WAIT_M
            } else {
                WAIT_M
            };
            let to = stand_off([px, pz], core.player_id, out);
            return match gate::walk(core, body, route, to, 3.0, d > 60.0, tick) {
                Some(Ok(intent)) => Do::Go(intent),
                // Near enough to wait where it is.
                Some(Err(_)) if d <= 2.0 * out => Do::Go(watch),
                Some(Err(why)) => Do::Fail(why),
                None => Do::Go(watch),
            };
        }
        let since = *self.open.get_or_insert(tick);
        let Some((id, [bx, by, bz])) = bag else {
            // Its bag's word follows the mark's by a moment.
            return if tick.wrapping_sub(since) < VERDICT_TICKS {
                Do::Go(watch)
            } else {
                over
            };
        };
        let theirs = spares
            && tracks.recent(tick, TICK_HZ).any(|t| {
                t.bare && !core.is_agent(t.id) && (t.pos[0] - bx).hypot(t.pos[2] - bz) <= THEIRS_M
            });
        if theirs {
            return if tick.wrapping_sub(since) < THEIRS_TICKS {
                Do::Go(watch)
            } else {
                over
            };
        }
        let look = Intent {
            look: Look::Point([bx, by + 0.3, bz]),
            ..Intent::IDLE
        };
        if let Some((at, before)) = self.sent {
            if tick.wrapping_sub(at) < VERDICT_TICKS {
                return Do::Go(look);
            }
            self.sent = None;
            self.tries += 1;
            // It took what fitted, and the rest is for whoever is next.
            if gained > before {
                return Do::Done;
            }
            if self.tries >= LOOT_TRIES {
                return Do::Fail(Why::Refused);
            }
        }
        let d = (bx - x).hypot(bz - z);
        if d > reach {
            let straight = Intent::walk(yaw_toward(bx - x, bz - z));
            if prize.is_coffer() {
                return Do::Go(straight);
            }
            return match gate::walk(core, body, route, [bx, bz], reach - 0.5, true, tick) {
                Some(Ok(intent)) => Do::Go(intent),
                Some(Err(why)) => Do::Fail(why),
                None => Do::Go(straight),
            };
        }
        if !hand_reaches(core, body, id) {
            return Do::Fail(Why::Blocked);
        }
        if hands.settled_on_point() {
            Do::Loot(look)
        } else {
            Do::Go(look)
        }
    }
}

/// The crate standing open at a mark: its bag's id and where it lies.
fn bag_at(core: &ClientCore, x: f32, z: f32) -> Option<(u32, [f32; 3])> {
    core.bags
        .entries()
        .iter()
        .filter(|b| b.kind == BAG_KIND_CRATE)
        .map(|b| {
            let at = [
                b.qx as f32 * POS_XZ_Q,
                b.qy as f32 * POS_Y_Q,
                b.qz as f32 * POS_XZ_Q,
            ];
            (b.id, at)
        })
        .find(|(_, at)| (at[0] - x).hypot(at[2] - z) <= 4.0)
}

/// Where agent `id` waits round (`at`): `out` metres off, one of eight ways,
/// so those who come do not stand in one spot.
fn stand_off(at: [f32; 2], id: u32, out: f32) -> [f32; 2] {
    let (dx, dz) = sim_core::yaw_dir(((id.wrapping_mul(0x9e37_79b9) >> 29) as u16) << 13);
    [at[0] + dx * out, at[1] + dz * out]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prize(slot: usize, d: f32, opens: f32, key: u32) -> Prize {
        Prize {
            slot: Some(slot),
            at: [d, 0.0, 0.0],
            opens,
            key,
        }
    }

    /// Of seventy-five agents twelve are dealt a crate and six the coffer,
    /// every one of them counting the same; another crate is dealt afresh;
    /// and one alone goes.
    #[test]
    fn a_sixth_of_the_agents_are_dealt_a_crate_and_all_agree_who() {
        let ids: Vec<u32> = (0..75)
            .map(|s| protocol::player_id(1 + s % 7, s as usize))
            .collect();
        let go = |p: Prize| -> Vec<u32> {
            let place = |me| greet::turn(me, ids.iter().copied(), p.key, p.name().as_bytes());
            let dealt = |id: &u32| super::dealt(*id, ids.len(), &p, place);
            ids.iter().copied().filter(dealt).collect()
        };
        let one = go(prize(0, 0.0, 0.0, 900));
        assert_eq!(one.len(), 12);
        assert_eq!(one, go(prize(0, 0.0, 0.0, 900)));
        assert_ne!(one, go(prize(0, 0.0, 0.0, 9_000)));
        assert_eq!(go(prize(BEACON_COFFER, 0.0, 0.0, 900)).len(), 6);
        assert!(super::dealt(7, 1, &prize(0, 0.0, 0.0, 1), |_| 0));
    }

    /// It sets out to be there a minute early, not at the first word of a
    /// far-off count, never from across the island, and not for one that has
    /// lain open.
    #[test]
    fn it_sets_out_in_time_and_not_for_an_old_one() {
        let due = |slot, d, opens| prize(slot, d, opens, 1).due([0.0, 0.0]);
        assert!(due(0, 350.0, 150.0));
        assert!(!due(0, 350.0, 400.0), "minutes early");
        assert!(!due(0, 701.0, 200.0), "too far");
        assert!(due(0, 300.0, 0.0), "just open, and near");
        assert!(!due(0, 600.0, 0.0), "it would be bare by then");
        assert!(!due(0, 10.0, -STALE_S));
        assert!(due(BEACON_COFFER, 350.0, 190.0), "the climb counts");
    }

    #[test]
    fn a_vault_stands_at_every_landmark_and_a_spot_off_it() {
        let haven = sim_core::terrain::haven(20260731);
        let live = haven.marks.iter().filter(|m| m.live).count();
        assert_eq!(vaults(&haven).count(), live);
        for id in 0..40 {
            let [x, z] = stand_off([100.0, 100.0], id, WAIT_M);
            assert!(((x - 100.0).hypot(z - 100.0) - WAIT_M).abs() < 0.1);
        }
    }
}
