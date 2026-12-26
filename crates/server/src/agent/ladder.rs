//! A ladder somebody leaned where this body means to build. One goes up in
//! anyone's claim and on bare ground, and no foundation or station goes in
//! through it, so it is taken down, as any hand may (`deploy::pick_up_hand`).
//! One in nobody's way is left alone.

use crate::agent::hands::Hands;
use crate::agent::home::HOLD_TICKS;
use crate::agent::intent::{yaw_toward, Intent, Look};
use client_core::core::ClientCore;
use protocol::EntityState;
use sim_core::bots::OpAddr;
use sim_core::build::{anchor, BUILD_REACH_M};
use sim_core::deploy::{piece_crosses_deploys, rec_anchor, DeployRec, ARCH_LADDER};
use sim_core::footprint::Pose;
use sim_core::limits::TICK_HZ;
use sim_core::movement::{POS_XZ_Q, POS_Y_Q};
use sim_core::reach::{clear_from, Target};

/// A ladder that would not come away is let be this long, and what waits on
/// it with it.
pub const LET_BE_TICKS: u32 = 120 * TICK_HZ;
/// A press is answered within this long, by the mirror losing the ladder;
/// and presses before it is let be.
const VERDICT_TICKS: u32 = 3 * TICK_HZ;
const TRIES: u8 = 3;
/// The last steps up to one, at most.
const WALK_TICKS: u32 = 6 * TICK_HZ;
/// Inside the hand's reach by this much.
const REACH_SLACK_M: f32 = 0.25;

fn ladders(core: &ClientCore) -> impl Iterator<Item = &DeployRec> + '_ {
    let have = core.deploy_defs_have.min(core.deploy_defs.def_count);
    core.deploys.entries().iter().filter(move |d| {
        u16::from(d.row) < have && core.deploy_defs.defs[usize::from(d.row)].arch == ARCH_LADDER
    })
}

fn addr(d: &DeployRec) -> OpAddr {
    OpAddr {
        cx: d.cx,
        cz: d.cz,
        level: d.level,
        loc: d.loc,
    }
}

/// The ladder a piece of `shape` at `at` would cut through, by the rule the
/// server refuses it by.
pub fn under_piece(core: &ClientCore, shape: u8, at: OpAddr) -> Option<OpAddr> {
    let cols = core.pieces.cols();
    ladders(core)
        .find(|d| {
            piece_crosses_deploys(
                cols,
                std::slice::from_ref(*d),
                &core.deploy_defs,
                shape,
                at.cx,
                at.cz,
                at.level,
                at.loc,
            )
        })
        .map(addr)
}

/// The ladder standing where an `arch` deployable at `at` would.
pub fn under_kit(core: &ClientCore, arch: u8, at: OpAddr, pose: Pose) -> Option<OpAddr> {
    let probe = DeployRec {
        cx: at.cx,
        cz: at.cz,
        level: at.level,
        pose,
        ..DeployRec::default()
    };
    let rect = probe.rect(arch)?;
    ladders(core)
        .find(|d| d.level == at.level && d.rect(ARCH_LADDER).is_some_and(|r| r.overlaps(&rect)))
        .map(addr)
}

/// Where a hand takes hold of the ladder at `at`, from this body.
fn hold(core: &ClientCore, body: &EntityState, at: OpAddr) -> Option<Target> {
    let rec = ladders(core).find(|&d| addr(d) == at)?;
    Some(Target::standing(
        core.predict.seed(),
        core.haven(),
        core.pieces.cols(),
        rec,
        ARCH_LADDER,
    ))
    .filter(|t| {
        let (x, z) = (body.qx as f32 * POS_XZ_Q, body.qz as f32 * POS_XZ_Q);
        (t.x - x).hypot(t.z - z) <= BUILD_REACH_M - REACH_SLACK_M
    })
}

/// Would the server let this body's hand take the ladder at `at` from here:
/// in reach, and in plain sight.
pub fn in_hand(core: &ClientCore, body: &EntityState, at: OpAddr) -> bool {
    let feet = body.qy as f32 * POS_Y_Q;
    let eye = (
        body.qx as f32 * POS_XZ_Q,
        feet + crate::agent::tracks::eye_m(core.crouched()),
        body.qz as f32 * POS_XZ_Q,
    );
    hold(core, body, at).is_some_and(|t| {
        let (seed, haven, cols) = (core.predict.seed(), core.haven(), core.pieces.cols());
        clear_from(seed, haven, cols, core.card_doors, eye, feet, t)
    })
}

/// Is the ladder at `at` the nearest thing built to a body at (`x`, `z`):
/// what a person stands by to take it, and not the wall behind it.
fn nearest(core: &ClientCore, at: OpAddr, x: f32, z: f32) -> bool {
    let cols = core.pieces.cols();
    let off = |(ax, az): (f32, f32)| (ax - x).hypot(az - z);
    let deploys = core.deploys.entries();
    let Some(own) = deploys.iter().find(|d| addr(d) == at) else {
        return false;
    };
    let mine = off(rec_anchor(cols, own));
    let pieces = core.pieces.entries().iter();
    pieces
        .map(|p| off(anchor(p.cx, p.cz, p.loc)))
        .chain(
            deploys
                .iter()
                .filter(|d| addr(d) != at)
                .map(|d| off(rec_anchor(cols, d))),
        )
        .all(|d| mine < d)
}

/// Taking one ladder down.
#[derive(Clone, Copy, Debug, Default)]
pub struct Lift {
    at: Option<OpAddr>,
    /// Walking up to it since, and standing by it since.
    began: u32,
    since: u32,
    sent: Option<u32>,
    tries: u8,
}

/// What a [`Lift`] wants next.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hand {
    Go(Intent),
    /// Take it up, holding this intent.
    Take(Intent),
    /// It will not come away.
    LetBe,
}

impl Lift {
    pub const IDLE: Lift = Lift {
        at: None,
        began: 0,
        since: 0,
        sent: None,
        tries: 0,
    };

    /// Up to the ladder at `at` ([`in_hand`]), eyes on it, then the
    /// take-down's key.
    pub fn step(
        &mut self,
        core: &ClientCore,
        body: &EntityState,
        hands: &Hands,
        at: OpAddr,
        tick: u32,
    ) -> Hand {
        if self.at != Some(at) {
            *self = Lift {
                at: Some(at),
                began: tick,
                since: tick,
                ..Lift::IDLE
            };
        }
        let Some(t) = hold(core, body, at) else {
            return Hand::LetBe;
        };
        let intent = Intent {
            look: Look::Point([t.x, t.base_y + t.mid, t.z]),
            ..Intent::IDLE
        };
        let late = |since: u32| tick.wrapping_sub(since) >= VERDICT_TICKS;
        if self.tries >= TRIES && self.sent.is_none_or(late) {
            *self = Lift::IDLE;
            return Hand::LetBe;
        }
        let (x, z) = (body.qx as f32 * POS_XZ_Q, body.qz as f32 * POS_XZ_Q);
        if self.sent.is_none() && !nearest(core, at, x, z) {
            if tick.wrapping_sub(self.began) >= WALK_TICKS {
                *self = Lift::IDLE;
                return Hand::LetBe;
            }
            self.since = tick;
            return Hand::Go(Intent::walk(yaw_toward(t.x - x, t.z - z)));
        }
        if tick.wrapping_sub(self.since) < HOLD_TICKS
            || !hands.settled_on_point()
            || !self.sent.is_none_or(late)
        {
            return Hand::Go(intent);
        }
        self.sent = Some(tick);
        self.tries += 1;
        Hand::Take(intent)
    }
}
