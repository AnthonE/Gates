//! Working a teammate's doors as a player works them: one at a time,
//! walked up to square on, opened with `E`, walked straight through and
//! shut behind ([`Doors`]). A lock that does not know it takes the code a
//! teammate gave (an external agent's `"code"`, kept as a [`LockCode`]),
//! entered once at its keypad. The route's metre grid has no room by a
//! door for what stands round it, so the last steps are walked, stepping
//! round what is in the way.
//!
//! Which door: from outside, one that opens on open ground ([`way_in`]);
//! further in, the nearest one near where it is going, when the route says
//! there is no way there ([`nearest_door`]); the nearest one after a
//! teammate on the other side of a wall ([`walled_between`],
//! [`Leave::after`]); and out of a teammate's base before a walk into the
//! island, walled in on a built floor ([`enclosed`], [`Leave::out`]).

use crate::agent::build::{aim_point, door_open, e_picks_by, look_at, PRESS_SLACK_M};
use crate::agent::hands::Hands;
use crate::agent::home::HOLD_TICKS;
use crate::agent::intent::{yaw_toward, Intent, Look};
use crate::agent::lock::LockCode;
use crate::agent::route::{Route, Step};
use crate::agent::tracks::{clear_line, Sight};
use crate::mind::Why;
use client_core::core::ClientCore;
use protocol::EntityState;
use sim_core::bots::OpAddr;
use sim_core::build::{
    anchor, build_cell_of, BUILD_CELL_M, LOC_DIAG_A, LOC_DIAG_B, LOC_EDGE_XLO, LOC_EDGE_ZLO,
    SHAPE_DOORWAY, SHAPE_FRAME,
};
use sim_core::collide::ColIndex;
use sim_core::deploy::{
    ARCH_DOOR, ARCH_DOUBLE_DOOR, ARCH_GARAGE_DOOR, REFUSE_D_AUTH_FULL, REFUSE_D_LOCKOUT,
    REFUSE_D_OWNER,
};
use sim_core::input::BTN_JUMP;
use sim_core::limits::TICK_HZ;
use sim_core::movement::{POS_XZ_Q, POS_Y_Q};
use sim_core::terrain::Haven;
use sim_core::yaw_dir;

/// Doors this near the chest are the ones in the way to it.
pub const HOP_M: f32 = 12.0;
/// Where a door is worked from: this far out on its doorway's middle
/// line, square in front of it (an open leaf does not stand in the way)...
pub const HOP_STAND_M: f32 = 0.8;
/// ...within this of that spot. A route that gives up nearer than
/// [`HOP_STRAIGHT_M`] to it walks the rest straight.
pub const HOP_NEAR_M: f32 = 0.6;
pub const HOP_STRAIGHT_M: f32 = 3.0;
/// The walk through lines up on the doorway's middle this far out, to
/// within [`HOP_LINE_M`] of it, then walks straight through...
pub const HOP_LINE_OUT_M: f32 = 0.45;
pub const HOP_LINE_M: f32 = 0.15;
/// ...and is through once this far past it, still in line with it.
pub const HOP_PAST_M: f32 = 0.6;
/// A straight walk that has come no closer by this much in this long has
/// something in its way, and side-steps it this long.
pub const DODGE_PROGRESS_M: f32 = 0.2;
pub const DODGE_AFTER_TICKS: u32 = TICK_HZ;
pub const DODGE_TICKS: u32 = TICK_HZ * 2 / 3;
/// One stage of a door (the walk up, the press, the walk through, the
/// shut) that has not finished in this long is given up.
pub const HOP_STAGE_TICKS: u32 = 15 * TICK_HZ;
/// Closer than its best by this much is progress on the walk up, which
/// restarts that stage's clock.
const HOP_PROGRESS_M: f32 = 0.5;
/// A door opens on open ground when nothing built stands this far straight
/// out from it: past an airlock's far wall.
const OPEN_GROUND_M: f32 = 4.0;
/// Doors one delivery goes through on the way in, at most.
pub const MAX_DOORS: usize = 4;
/// Presses that came to nothing before the delivery gives up.
pub const MAX_TRIES: u8 = 6;
/// The way out of a teammate's base is a door this near...
pub const LEAVE_M: f32 = 8.0;
/// ...and walled in is a wall this near every way.
pub const ENCLOSED_M: f32 = 6.0;
/// A way out or through that came to nothing is not tried again for this
/// long.
pub const LEAVE_RETRY_TICKS: u32 = 30 * TICK_HZ;
/// A follow does not go back through the door it just came through for
/// this long.
pub const BACK_THROUGH_TICKS: u32 = 10 * TICK_HZ;
/// An answer to a press comes within this long.
const VERDICT_TICKS: u32 = 3 * TICK_HZ;

/// What a walk through a door wants next. `explorer.rs` sends the verbs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Through {
    Go(Intent),
    /// Press use on the door at this address.
    Use(OpAddr, Intent),
    /// Enter the team's code at the lock at this address.
    Enter(OpAddr, LockCode, Intent),
    /// Through this door, and it is shut behind.
    Passed(OpAddr),
    /// This door could not be got to or through.
    GaveUp(OpAddr),
    /// A lock it has no code for, or presses that came to nothing.
    Fail(Why),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Approach,
    Open,
    Through,
    Shut,
}

/// One door on the way: walked up to, opened, walked through, shut.
#[derive(Clone, Copy, Debug)]
struct Hop {
    at: OpAddr,
    stage: Stage,
    /// The spot it is worked from, on this side.
    near: [f32; 2],
    /// The doorway's middle and its normal, pointing to this side.
    mid: [f32; 2],
    out: [f32; 2],
    since: u32,
    /// The walk up's closest to `near` yet: its stage is timed from the
    /// last time it got closer, so a door begun from across the island is
    /// not given up halfway there.
    closest: f32,
    /// A use went out at this tick.
    sent: Option<u32>,
    /// Walking straight: the closest it has come and when, a side-step
    /// round what stands in the way until a tick, and which side is next.
    straight: bool,
    best: Option<(f32, u32)>,
    dodge: Option<(u32, u16)>,
    left: bool,
}

/// A door's doorway: its middle, and the normal its two sides are told
/// apart by — a grid edge's anchor and axis, or, for a doorway the grid
/// cannot name (the door's address spells its id, freeform W4), its own
/// collision row's.
fn doorway(cols: &ColIndex, at: OpAddr) -> ([f32; 2], [f32; 2]) {
    if let Some(p) = sim_core::deploy::posed_insert(cols, at.cx, at.cz, at.level, at.loc) {
        return ([p.x, p.z], [p.normal.0, p.normal.1]);
    }
    let (ax, az) = anchor(at.cx, at.cz, at.loc);
    let n = if at.loc == LOC_EDGE_XLO {
        [1.0, 0.0]
    } else {
        [0.0, 1.0]
    };
    ([ax, az], n)
}

/// Does the doorway's floor stand over the feet by more than they step up?
/// The way in is a jump then: a plot that falls away toward the door has a
/// sill a body can drop out of and not walk back over.
pub fn sill_over(
    core: &ClientCore,
    seed: u64,
    haven: &Haven,
    body: &EntityState,
    at: OpAddr,
) -> bool {
    let cols = core.pieces.cols();
    let floor = match sim_core::deploy::posed_insert(cols, at.cx, at.cz, at.level, at.loc) {
        Some(p) => p.floor_y,
        None => {
            let plate = cols.plate(at.cx, at.cz).unwrap_or(0);
            sim_core::build::column_floor_y(seed, haven, at.cx, at.cz, plate)
                + sim_core::build::level_y(at.level)
        }
    };
    floor - body.qy as f32 * POS_Y_Q > crate::agent::site::SILL_MAX_M
}

/// A walk up to and through a doorway, jumping when its sill is `over` the
/// feet.
pub fn up_sill(mut walk: Intent, over: bool) -> Intent {
    if over {
        walk.buttons |= BTN_JUMP;
    }
    walk
}

impl Hop {
    fn new(at: OpAddr, cols: &ColIndex, x: f32, z: f32, tick: u32) -> Self {
        let ([ax, az], n) = doorway(cols, at);
        let side = if (x - ax) * n[0] + (z - az) * n[1] >= 0.0 {
            1.0
        } else {
            -1.0
        };
        let out = [n[0] * side, n[1] * side];
        Self {
            at,
            stage: Stage::Approach,
            near: [ax + out[0] * HOP_STAND_M, az + out[1] * HOP_STAND_M],
            mid: [ax, az],
            out,
            since: tick,
            closest: f32::MAX,
            sent: None,
            straight: false,
            best: None,
            dodge: None,
            left: false,
        }
    }

    /// Straight at `to`, as a person crosses a room: no closer in
    /// [`DODGE_AFTER_TICKS`] is something in the way, stepped round to one
    /// side for [`DODGE_TICKS`], the other side the next time.
    fn straight_to(&mut self, to: [f32; 2], x: f32, z: f32, tick: u32) -> Intent {
        let yaw = yaw_toward(to[0] - x, to[1] - z);
        if let Some((until, side)) = self.dodge {
            if tick.wrapping_sub(until) > u32::MAX / 2 {
                return Intent::walk(side);
            }
            self.dodge = None;
            self.best = None;
        }
        let left = (to[0] - x).hypot(to[1] - z);
        match self.best {
            Some((best, at)) if left > best - DODGE_PROGRESS_M => {
                if tick.wrapping_sub(at) >= DODGE_AFTER_TICKS {
                    self.left = !self.left;
                    let quarter = 1u16 << 14;
                    let side = if self.left {
                        yaw.wrapping_sub(quarter)
                    } else {
                        yaw.wrapping_add(quarter)
                    };
                    self.dodge = Some((tick.wrapping_add(DODGE_TICKS), side));
                    return Intent::walk(side);
                }
            }
            _ => self.best = Some((left, tick)),
        }
        Intent::walk(yaw)
    }

    /// How far past the doorway, on the far side, (`x`, `z`) stands, and
    /// how far off its middle line.
    fn past(&self, x: f32, z: f32) -> (f32, f32) {
        let (dx, dz) = (x - self.mid[0], z - self.mid[1]);
        (
            -(dx * self.out[0] + dz * self.out[1]),
            (dx * self.out[1] - dz * self.out[0]).abs(),
        )
    }

    /// A point on the doorway's middle line, `m` out on this side (less
    /// than zero: on the far side).
    fn on_line(&self, m: f32) -> [f32; 2] {
        [self.mid[0] + self.out[0] * m, self.mid[1] + self.out[1] * m]
    }

    fn next(&mut self, stage: Stage, tick: u32) {
        self.stage = stage;
        self.since = tick;
        self.closest = f32::MAX;
        self.sent = None;
        self.best = None;
        self.dodge = None;
    }
}

/// The doors in the team's way as a person works them: one at a time,
/// walked up to, opened with `E`, walked through and shut behind. A lock
/// that does not know it is given the team's code first, once.
#[derive(Clone, Copy, Debug, Default)]
pub struct Doors {
    hop: Option<Hop>,
    /// A lock did not know it, here, since this tick: the code goes in...
    knock: Option<(OpAddr, u32)>,
    /// ...and went in at this tick, awaiting the lock's answer.
    entering: Option<(OpAddr, u32)>,
    tries: u8,
}

impl Doors {
    /// A door, a code or a lock's answer in hand.
    pub fn busy(&self) -> bool {
        self.hop.is_some() || self.knock.is_some() || self.entering.is_some()
    }

    /// Through `door` next, from this side.
    pub fn begin(&mut self, door: OpAddr, cols: &ColIndex, x: f32, z: f32, tick: u32) {
        self.hop = Some(Hop::new(door, cols, x, z, tick));
    }

    /// [`Doors::begin`] for a door on the way to `goal`: worked from the
    /// side the goal is not on. Where the body stands does not say which
    /// side that is: arriving from behind a base, a body is on the inner
    /// side of its far wall's plane while it is still outside, and a door
    /// worked from there is walked at through the wall.
    pub fn begin_toward(&mut self, door: OpAddr, cols: &ColIndex, goal: [f32; 2], tick: u32) {
        let ([ax, az], _) = doorway(cols, door);
        // The goal reflected through the doorway: a point on its far side.
        self.begin(door, cols, 2.0 * ax - goal[0], 2.0 * az - goal[1], tick);
    }

    /// The lock at `at` refused it: the code goes in there next.
    pub fn knock_at(&mut self, at: OpAddr) {
        self.knock = Some((at, 0));
    }

    /// Drop the door in hand.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// A step went out at `tick`.
    pub fn sent(&mut self, what: &Through, tick: u32) {
        match *what {
            Through::Use(..) => {
                if let Some(h) = self.hop.as_mut() {
                    h.sent = Some(tick);
                }
            }
            Through::Enter(at, ..) => self.entering = Some((at, tick)),
            _ => {}
        }
    }

    /// A deploy refusal; true when it was this door's. A lock refused the
    /// door pressed (`REFUSE_D_OWNER`): the code goes in first. A code that
    /// went in was not taken; a lock that has locked this body out, or has
    /// no room for it on its list, never will take one.
    pub fn on_refused(&mut self, reason: u8) -> bool {
        let reason = u32::from(reason);
        if self.entering.take().is_some() {
            self.knock = None;
            self.tries = match reason {
                REFUSE_D_LOCKOUT | REFUSE_D_AUTH_FULL => MAX_TRIES,
                _ => self.tries.saturating_add(1),
            };
            return true;
        }
        if reason != REFUSE_D_OWNER {
            return false;
        }
        match self.hop.as_mut().filter(|h| h.sent.is_some()) {
            Some(h) => {
                h.sent = None;
                self.knock = Some((h.at, 0));
                true
            }
            None => false,
        }
    }

    /// A lock let it through: the code entered there was right, and what
    /// it refused is pressed again.
    pub fn on_auth(&mut self, cx: u16, cz: u16, level: u8, loc: u8) {
        if self
            .entering
            .is_some_and(|(at, _)| (at.cx, at.cz, at.level, at.loc) == (cx, cz, level, loc))
        {
            self.entering = None;
            self.knock = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        core: &mut ClientCore,
        seed: u64,
        haven: &Haven,
        body: &EntityState,
        hands: &Hands,
        route: &mut Route,
        code: Option<LockCode>,
        tick: u32,
    ) -> Through {
        let (x, z) = (body.qx as f32 * POS_XZ_Q, body.qz as f32 * POS_XZ_Q);
        if self.tries >= MAX_TRIES {
            self.clear();
            return Through::Fail(Why::Door);
        }
        // The team's code at a lock that did not know it: entered looking
        // at the keypad, then what it refused is pressed again.
        if let Some((at, sent)) = self.entering {
            if tick.wrapping_sub(sent) < VERDICT_TICKS {
                return Through::Go(look_at(seed, haven, core, at));
            }
            self.entering = None;
            self.knock = None;
            self.tries = self.tries.saturating_add(1);
        }
        if let Some((at, since)) = self.knock {
            let Some(code) = code else {
                self.clear();
                return Through::Fail(Why::Locked);
            };
            let since = if since == 0 { tick } else { since };
            self.knock = Some((at, since));
            let intent = Intent {
                look: Look::Point(aim_point(core, seed, haven, at, x, z)),
                ..Intent::IDLE
            };
            if tick.wrapping_sub(since) >= HOLD_TICKS
                && hands.settled_on_point()
                && e_picks_by(core, x, z, hands.view().0, at, PRESS_SLACK_M)
            {
                return Through::Enter(at, code, intent);
            }
            if tick.wrapping_sub(since) >= VERDICT_TICKS {
                self.knock = None;
                self.tries = self.tries.saturating_add(1);
            }
            return Through::Go(intent);
        }
        let Some(mut h) = self.hop else {
            return Through::Go(Intent::IDLE);
        };
        if tick.wrapping_sub(h.since) >= HOP_STAGE_TICKS {
            self.hop = None;
            // Through, and only the leaf left open: on regardless.
            return if h.stage == Stage::Shut {
                Through::Passed(h.at)
            } else {
                Through::GaveUp(h.at)
            };
        }
        let door = h.at;
        let aim = |core: &ClientCore| Intent {
            look: Look::Point(aim_point(core, seed, haven, door, x, z)),
            ..Intent::IDLE
        };
        // The press on this door, once the eyes have settled on it and it
        // is what a player's `E` would take from here; one unanswered
        // press counts against the tries.
        let press = |h: &mut Hop, core: &ClientCore, tries: &mut u8| {
            let intent = aim(core);
            match h.sent {
                Some(sent) if tick.wrapping_sub(sent) < VERDICT_TICKS => Through::Go(intent),
                sent => {
                    if sent.is_some() {
                        h.sent = None;
                        *tries = tries.saturating_add(1);
                    }
                    if tick.wrapping_sub(h.since) >= HOLD_TICKS
                        && hands.settled_on_point()
                        && e_picks_by(core, x, z, hands.view().0, door, PRESS_SLACK_M)
                    {
                        Through::Use(door, intent)
                    } else {
                        Through::Go(intent)
                    }
                }
            }
        };
        let out = match h.stage {
            Stage::Approach => {
                if (h.near[0] - x).hypot(h.near[1] - z) <= HOP_NEAR_M {
                    h.next(Stage::Open, tick);
                    Through::Go(Intent::IDLE)
                } else {
                    let left = (h.near[0] - x).hypot(h.near[1] - z);
                    if left + HOP_PROGRESS_M < h.closest {
                        h.closest = left;
                        h.since = tick;
                    }
                    let step = if h.straight {
                        Step::Blocked
                    } else {
                        route.to(core, body, h.near, 0.5, false, tick)
                    };
                    match step {
                        step @ Step::Walk { .. } => {
                            Through::Go(step.walk().unwrap_or(Intent::IDLE))
                        }
                        // Far, or a wall or a shut door between: walking
                        // straight would walk into it for the stage's whole
                        // time (the side of a door across its own leaf, or
                        // an airlock's inner door from outside the base).
                        Step::Blocked
                            if left > HOP_STRAIGHT_M || walled_between(core, [x, z], h.near) =>
                        {
                            self.hop = None;
                            return Through::GaveUp(door);
                        }
                        // The route's metre grid has no room by a door
                        // for what stands round it: near, the rest is
                        // walked straight.
                        Step::Blocked => {
                            h.straight = true;
                            Through::Go(h.straight_to(h.near, x, z, tick))
                        }
                        _ => Through::Go(h.straight_to(h.near, x, z, tick)),
                    }
                }
            }
            Stage::Open => match door_open(core, door) {
                // Open, or gone: the doorway is the way.
                Some(true) | None => {
                    h.next(Stage::Through, tick);
                    Through::Go(Intent::IDLE)
                }
                Some(false) => press(&mut h, core, &mut self.tries),
            },
            // Straight, as a person walks a doorway: onto its middle line
            // just short of it, then through.
            Stage::Through => {
                let (past, off) = h.past(x, z);
                if past >= HOP_PAST_M && off <= 1.0 {
                    h.next(Stage::Shut, tick);
                    Through::Go(Intent::IDLE)
                } else if door_open(core, door) == Some(false) {
                    // Shut on it: open it again.
                    h.next(Stage::Open, tick);
                    Through::Go(Intent::IDLE)
                } else {
                    let to = if past < 0.0 && off > HOP_LINE_M {
                        h.on_line(HOP_LINE_OUT_M)
                    } else {
                        h.on_line(-2.0 * HOP_PAST_M)
                    };
                    let up = past < 0.0 && sill_over(core, seed, haven, body, door);
                    Through::Go(up_sill(h.straight_to(to, x, z, tick), up))
                }
            }
            Stage::Shut => match (door_open(core, door), h.sent) {
                // Shut, or pressed and it did not swing: on regardless.
                (Some(false) | None, _) => {
                    self.hop = None;
                    return Through::Passed(door);
                }
                (Some(true), Some(sent)) if tick.wrapping_sub(sent) >= VERDICT_TICKS => {
                    self.hop = None;
                    return Through::Passed(door);
                }
                (Some(true), _) => press(&mut h, core, &mut self.tries),
            },
        };
        self.hop = Some(h);
        out
    }
}

/// The doors on its floor within `within` of `around`, not among `skip`:
/// the nearest to (`x`, `z`).
pub fn nearest_door(
    core: &ClientCore,
    around: [f32; 2],
    within: f32,
    level: u8,
    skip: &[Option<OpAddr>],
    x: f32,
    z: f32,
) -> Option<OpAddr> {
    let have = core.deploy_defs_have.min(core.deploy_defs.def_count);
    let mut best: Option<(f32, OpAddr)> = None;
    for d in core.deploys.entries() {
        if u16::from(d.row) >= have
            || !matches!(
                core.deploy_defs.defs[usize::from(d.row)].arch,
                ARCH_DOOR | ARCH_DOUBLE_DOOR | ARCH_GARAGE_DOOR
            )
            || !sim_core::deploy::is_edge_loc(d.loc)
            || door_level(core, d) != Some(level)
        {
            continue;
        }
        let at = OpAddr {
            cx: d.cx,
            cz: d.cz,
            level: d.level,
            loc: d.loc,
        };
        let ([ax, az], _) = doorway(core.pieces.cols(), at);
        if skip.contains(&Some(at)) || (ax - around[0]).hypot(az - around[1]) > within {
            continue;
        }
        let dist = (ax - x).hypot(az - z);
        if best.is_none_or(|b| dist < b.0) {
            best = Some((dist, at));
        }
    }
    best.map(|b| b.1)
}

/// How far off a doorway's line a body stands to be out of it: clear of the
/// leaf and the jambs, and a box in the room behind it.
const OUT_OF_DOOR_M: f32 = 0.7;
/// Nearer its line than this, it stands on the sill.
const SILL_M: f32 = 0.3;

/// The step off a doorway for a body that would otherwise stop in one: to the
/// side it is on, or, on the sill itself, the side `goal` is on. Crafting there, a crewmate slid into the
/// wall beside the door on its way out, came out of it behind the cupboard,
/// and starved in there with another who did the same.
pub fn off_the_sill(core: &ClientCore, goal: [f32; 2], x: f32, z: f32) -> Option<Intent> {
    let door = nearest_door(core, [x, z], 2.0 * OUT_OF_DOOR_M, 0, &[], x, z)?;
    let (mid, n) = doorway(core.pieces.cols(), door);
    let along = |p: [f32; 2]| (p[0] - mid[0]) * n[0] + (p[1] - mid[1]) * n[1];
    let from = along([x, z]);
    let to = if from.abs() < SILL_M {
        along(goal)
    } else {
        from
    };
    let way = if to < 0.0 { -1.0 } else { 1.0 };
    let across = ((x - mid[0]) * n[1] - (z - mid[1]) * n[0]).abs();
    (from.abs() < OUT_OF_DOOR_M && across < OUT_OF_DOOR_M)
        .then(|| Intent::walk(yaw_toward(n[0] * way, n[1] * way)))
}

/// From outside a base, the way in to `goal` behind its walls: the nearest
/// door near it that opens on open ground. Asked before any walk at the goal
/// itself, which ends at the wall nearest it (the route's metre grid cannot
/// tell the wall's two sides apart there) and wears itself out on it. `None`
/// with nothing in the way, or no such door.
pub fn way_in(
    core: &ClientCore,
    goal: [f32; 2],
    skip: &[Option<OpAddr>],
    x: f32,
    z: f32,
) -> Option<OpAddr> {
    if !walled_between(core, [x, z], goal) {
        return None;
    }
    // Only so many doors stand near one goal: each that opens inward is
    // passed over for the next.
    let mut skips = [None; 4 * MAX_DOORS];
    let n = skip.len().min(2 * MAX_DOORS);
    skips[..n].copy_from_slice(&skip[..n]);
    for slot in n..skips.len() {
        let door = nearest_door(core, goal, HOP_M, 0, &skips, x, z)?;
        let (mid, normal) = doorway(core.pieces.cols(), door);
        if opens_out(core, mid, facing(mid, normal, goal, -1.0)) {
            return Some(door);
        }
        skips[slot] = Some(door);
    }
    None
}

/// The doorway's normal, pointing to `to`'s side of it, or for `way` -1 to
/// the other.
fn facing(mid: [f32; 2], normal: [f32; 2], to: [f32; 2], way: f32) -> [f32; 2] {
    let side = (to[0] - mid[0]) * normal[0] + (to[1] - mid[1]) * normal[1];
    let k = if side >= 0.0 { way } else { -way };
    [normal[0] * k, normal[1] * k]
}

/// Nothing built stands straight out from the doorway at `mid`, `dir` ways.
fn opens_out(core: &ClientCore, mid: [f32; 2], dir: [f32; 2]) -> bool {
    let at = |m: f32| [mid[0] + dir[0] * m, mid[1] + dir[1] * m];
    !walled_between(core, at(HOP_STAND_M), at(OPEN_GROUND_M))
}

/// From inside a base, the way out: of the doors within `within` it can walk
/// up to and has not been through, one that opens on open ground, else the
/// nearest. The nearest alone took a body in an airlock back into the room
/// it had come out of, and there it stayed.
fn way_out(
    core: &ClientCore,
    skip: &[Option<OpAddr>; MAX_DOORS],
    within: f32,
    x: f32,
    z: f32,
) -> Option<OpAddr> {
    let mut skips = [None; 4 * MAX_DOORS];
    skips[..MAX_DOORS].copy_from_slice(skip);
    let mut best = None;
    for slot in MAX_DOORS..skips.len() {
        let Some(door) = nearest_door(core, [x, z], within, 0, &skips, x, z) else {
            break;
        };
        skips[slot] = Some(door);
        let (mid, normal) = doorway(core.pieces.cols(), door);
        let near = facing(mid, normal, [x, z], 1.0);
        let stand = [
            mid[0] + near[0] * HOP_STAND_M,
            mid[1] + near[1] * HOP_STAND_M,
        ];
        if walled_between(core, [x, z], stand) {
            continue;
        }
        if opens_out(core, mid, [-near[0], -near[1]]) {
            return Some(door);
        }
        best = best.or(Some(door));
    }
    best.or_else(|| nearest_door(core, [x, z], within, 0, skip, x, z))
}

/// Doors whose doorways stand within `within` of `around`, on any storey:
/// what a bug report's trace counts round a goal that came to nothing
/// (`agent::trace`).
pub fn doors_near(core: &ClientCore, around: [f32; 2], within: f32) -> u8 {
    let have = core.deploy_defs_have.min(core.deploy_defs.def_count);
    let n = core
        .deploys
        .entries()
        .iter()
        .filter(|d| {
            u16::from(d.row) < have
                && matches!(
                    core.deploy_defs.defs[usize::from(d.row)].arch,
                    ARCH_DOOR | ARCH_DOUBLE_DOOR | ARCH_GARAGE_DOOR
                )
                && sim_core::deploy::is_edge_loc(d.loc)
        })
        .filter(|d| {
            let at = OpAddr {
                cx: d.cx,
                cz: d.cz,
                level: d.level,
                loc: d.loc,
            };
            let ([ax, az], _) = doorway(core.pieces.cols(), at);
            (ax - around[0]).hypot(az - around[1]) <= within
        })
        .count();
    n.min(usize::from(u8::MAX)) as u8
}

/// The storey a door hangs on: its address's, or for a doorway the grid
/// cannot name, the doorway piece's — the address spells its id, level bits
/// and all. `None` for a door whose doorway the mirror does not hold.
fn door_level(core: &ClientCore, d: &sim_core::deploy::DeployRec) -> Option<u8> {
    if d.loc == sim_core::build::LOC_NONE {
        core.pieces
            .find(d.cx, d.cz, d.level, d.loc)
            .map(|r| r.level)
    } else {
        Some(d.level)
    }
}

/// Walls on every side of `at`, any door in them shut.
pub fn indoors(core: &ClientCore, at: [f32; 2]) -> bool {
    [[1.0, 0.2], [-1.0, -0.2], [0.2, 1.0], [-0.2, -1.0f32]]
        .iter()
        .all(|d| walled_between(core, at, [at[0] + d[0] * 12.0, at[1] + d[1] * 12.0]))
}

/// A wall, or a doorway with its door shut, stands across the ground-floor
/// line from `a` to `b`: one with a teammate a few metres off, but on the
/// other side of it.
pub fn walled_between(core: &ClientCore, a: [f32; 2], b: [f32; 2]) -> bool {
    stands_between(core, a, b, |door| door == Some(false))
}

/// Walls round `at` with no hole in them its lines out find: a doorway has
/// its door hung, open or shut.
pub fn unbroken(core: &ClientCore, at: [f32; 2]) -> bool {
    (0..16u16).all(|k| {
        // Off the grid's own lines, which run into corners.
        let (fx, fz) = yaw_dir((k << 12) + 0x300);
        let out = [at[0] + fx * 12.0, at[1] + fz * 12.0];
        stands_between(core, at, out, |door| door.is_some())
    })
}

/// [`walled_between`], with what counts of a doorway given its door: none,
/// or whether it is open.
fn stands_between(
    core: &ClientCore,
    a: [f32; 2],
    b: [f32; 2],
    counts: impl Fn(Option<bool>) -> bool,
) -> bool {
    let have = core.piece_defs_have;
    core.pieces.entries().iter().any(|r| {
        if r.level != 0 || u16::from(r.row) >= have {
            return false;
        }
        // The piece's line on the ground: an edge along z at x0 (XLO) or
        // along x at z0 (ZLO), or a diagonal across its cell (an airlock's
        // long side).
        let (x0, z0) = (
            f32::from(r.cx) * BUILD_CELL_M,
            f32::from(r.cz) * BUILD_CELL_M,
        );
        let s = BUILD_CELL_M;
        let (p, q) = match r.loc {
            LOC_EDGE_XLO => ([x0, z0], [x0, z0 + s]),
            LOC_EDGE_ZLO => ([x0, z0], [x0 + s, z0]),
            LOC_DIAG_A => ([x0, z0], [x0 + s, z0 + s]),
            LOC_DIAG_B => ([x0 + s, z0], [x0, z0 + s]),
            // An edge the grid cannot name lies along its collision row.
            sim_core::build::LOC_NONE => {
                let Some(h) = core
                    .pieces
                    .cols()
                    .hulls()
                    .find(sim_core::build::hull_key(r.id))
                    .filter(|h| h.kind == sim_core::hull::HULL_EDGE)
                else {
                    return false;
                };
                ([h.ox, h.oz], [h.ox + h.ux * s, h.oz + h.uz * s])
            }
            _ => return false,
        };
        if !crosses(a, b, p, q) {
            return false;
        }
        let shape = core.piece_defs.pieces[usize::from(r.row)].shape;
        if matches!(shape, SHAPE_DOORWAY | SHAPE_FRAME) {
            let (cx, cz, level, loc) = r.target();
            let addr = OpAddr { cx, cz, level, loc };
            counts(door_open(core, addr))
        } else {
            true
        }
    })
}

/// The segments `a`–`b` and `p`–`q` cross (touching counts).
fn crosses(a: [f32; 2], b: [f32; 2], p: [f32; 2], q: [f32; 2]) -> bool {
    let side = |o: [f32; 2], u: [f32; 2], v: [f32; 2]| {
        (u[0] - o[0]) * (v[1] - o[1]) - (u[1] - o[1]) * (v[0] - o[0])
    };
    let (d1, d2) = (side(p, q, a), side(p, q, b));
    let (d3, d4) = (side(a, b, p), side(a, b, q));
    if d1 * d2 > 0.0 || d3 * d4 > 0.0 {
        return false;
    }
    // Collinear: they cross only where their spans overlap.
    if d1 == 0.0 && d2 == 0.0 {
        let span = |i: usize| a[i].min(b[i]) <= p[i].max(q[i]) && p[i].min(q[i]) <= a[i].max(b[i]);
        return span(0) && span(1);
    }
    true
}

/// Walled in on a built floor: it stands on a foundation or floor, and a
/// wall, a door or a deployable is within [`ENCLOSED_M`] every way it
/// looks (eight bearings, chest high), as a room looks from inside.
pub fn enclosed(core: &mut ClientCore, haven: &Haven, body: &EntityState) -> bool {
    let (x, y, z) = (
        body.qx as f32 * POS_XZ_Q,
        body.qy as f32 * POS_Y_Q,
        body.qz as f32 * POS_XZ_Q,
    );
    let (cx, cz) = (build_cell_of(x), build_cell_of(z));
    if cx < 0 || cz < 0 || core.pieces.cols().plate(cx as u16, cz as u16).is_none() {
        return false;
    }
    let from = [x, y + 1.2, z];
    (0..8u16).all(|k| {
        let (fx, fz) = yaw_dir(k << 13);
        let to = [x + fx * ENCLOSED_M, y + 1.2, z + fz * ENCLOSED_M];
        clear_line(core, haven, from, to, ENCLOSED_M + 0.1) != Sight::Clear
    })
}

/// Out of a teammate's base before a walk into the island, and through a
/// door a teammate went through: [`Doors`] with the doors already passed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Leave {
    pub doors: Doors,
    passed: [Option<OpAddr>; MAX_DOORS],
    n: u8,
    /// The last door passed, and when: a follow does not turn straight
    /// back through it.
    last: Option<(OpAddr, u32)>,
    checked: Option<u32>,
    held: Option<u32>,
    /// A door on the way out that could not be got through: when, where
    /// the body stood, and why.
    failed: Option<(u32, [f32; 2], Why)>,
}

impl Leave {
    /// A try that came to nothing a moment ago.
    pub fn held(&self, tick: u32) -> bool {
        self.held
            .is_some_and(|t| tick.wrapping_sub(t) < LEAVE_RETRY_TICKS)
    }

    /// Still where a door would not let it out a moment ago (`here`,
    /// metres): why that door did not. A walk that then comes to nothing
    /// inside the walls failed for this, not for its own target.
    pub fn walled_in(&self, here: [f32; 2], tick: u32) -> Option<Why> {
        self.failed
            .filter(|&(at, p, _)| {
                tick.wrapping_sub(at) < LEAVE_RETRY_TICKS
                    && (p[0] - here[0]).hypot(p[1] - here[1]) <= LEAVE_M
            })
            .map(|(.., why)| why)
    }

    /// Through the nearest door on its floor within `within`, not passed
    /// already on this way out. False when there is none.
    fn through_nearest(
        &mut self,
        core: &ClientCore,
        body: &EntityState,
        within: f32,
        tick: u32,
    ) -> bool {
        let (x, z) = (body.qx as f32 * POS_XZ_Q, body.qz as f32 * POS_XZ_Q);
        if usize::from(self.n) >= MAX_DOORS {
            return false;
        }
        match way_out(core, &self.passed, within, x, z) {
            Some(door) => {
                self.doors.begin(door, core.pieces.cols(), x, z, tick);
                true
            }
            None => false,
        }
    }

    /// After a teammate there is no way to: through the nearest door
    /// within `within`, unless it is the one just passed. False when there
    /// is none, or a try came to nothing a moment ago.
    pub fn after(&mut self, core: &ClientCore, body: &EntityState, within: f32, tick: u32) -> bool {
        if self.held(tick) {
            return false;
        }
        let (x, z) = (body.qx as f32 * POS_XZ_Q, body.qz as f32 * POS_XZ_Q);
        let skip = [self
            .last
            .filter(|&(_, at)| tick.wrapping_sub(at) < BACK_THROUGH_TICKS)
            .map(|(door, _)| door)];
        match nearest_door(core, [x, z], within, 0, &skip, x, z) {
            Some(door) => {
                self.doors.begin(door, core.pieces.cols(), x, z, tick);
                true
            }
            None => false,
        }
    }

    /// The door in hand, if any: its next step. Through it, it is
    /// remembered as passed; one that could not be got through holds
    /// further tries a while.
    #[allow(clippy::too_many_arguments)]
    pub fn going(
        &mut self,
        core: &mut ClientCore,
        seed: u64,
        haven: &Haven,
        body: &EntityState,
        hands: &Hands,
        route: &mut Route,
        code: Option<LockCode>,
        tick: u32,
    ) -> Option<Through> {
        if !self.doors.busy() {
            return None;
        }
        let step = self
            .doors
            .step(core, seed, haven, body, hands, route, code, tick);
        match step {
            Through::Passed(at) => {
                if usize::from(self.n) < MAX_DOORS {
                    self.passed[usize::from(self.n)] = Some(at);
                    self.n += 1;
                }
                self.last = Some((at, tick));
                // Look again at once: still walled in is another door.
                self.checked = None;
                Some(Through::Go(Intent::IDLE))
            }
            Through::GaveUp(_) | Through::Fail(_) => {
                let why = match step {
                    Through::Fail(why) => why,
                    _ => Why::Door,
                };
                let at = [body.qx as f32 * POS_XZ_Q, body.qz as f32 * POS_XZ_Q];
                self.failed = Some((tick, at, why));
                self.doors.clear();
                self.held = Some(tick);
                // The next try may need a door this one went through.
                self.passed = [None; MAX_DOORS];
                self.n = 0;
                None
            }
            step => Some(step),
        }
    }

    /// Before a walk: walled in on a teammate's floor (once a second it
    /// looks), out through the nearest door. `None` once outside, or when
    /// there is no door to go by.
    #[allow(clippy::too_many_arguments)]
    pub fn out(
        &mut self,
        core: &mut ClientCore,
        seed: u64,
        haven: &Haven,
        body: &EntityState,
        hands: &Hands,
        route: &mut Route,
        code: Option<LockCode>,
        tick: u32,
    ) -> Option<Through> {
        if let Some(step) = self.going(core, seed, haven, body, hands, route, code, tick) {
            return Some(step);
        }
        if self.held(tick) || self.checked.is_some_and(|t| tick.wrapping_sub(t) < TICK_HZ) {
            return None;
        }
        self.checked = Some(tick);
        if core.team().count == 0 || !enclosed(core, haven, body) {
            // Out: the next time in is a new way.
            self.passed = [None; MAX_DOORS];
            self.n = 0;
            self.failed = None;
            return None;
        }
        if !self.through_nearest(core, body, LEAVE_M, tick) {
            self.held = Some(tick);
            self.passed = [None; MAX_DOORS];
            self.n = 0;
            return None;
        }
        self.going(core, seed, haven, body, hands, route, code, tick)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_core::build::{PieceRec, SHAPE_WALL};
    use sim_core::deploy::{DeployContent, DeployRec};

    /// A body on a door's sill steps off it, toward where it is going; one
    /// clear of it, or beside it, stays where it is.
    #[test]
    fn a_body_does_not_stop_in_a_doorway() {
        let mut core = Box::new(ClientCore::new(1, 1, 0));
        core.deploy_defs.defs[0].arch = ARCH_DOOR;
        core.deploy_defs.defs[0].hp = 100;
        (core.deploy_defs.def_count, core.deploy_defs_have) = (1, 1);
        let rec = sim_core::deploy::DeployRec {
            cx: 100,
            cz: 100,
            loc: sim_core::build::LOC_EDGE_ZLO,
            ..Default::default()
        };
        let mut buf = [0u8; protocol::event::MAX_EVENT_MSG_BYTES];
        let n = protocol::event::encode_event_deploy_placed(&rec, &mut buf).unwrap();
        core.on_stream(&buf[..n]).unwrap();
        let (x, z) = sim_core::build::anchor(100, 100, rec.loc);
        let step = |goal: f32, dx: f32, dz: f32| {
            off_the_sill(&core, [x, z + goal], x + dx, z + dz).and_then(|i| i.travel)
        };
        assert_eq!(step(5.0, 0.0, 0.1), Some(yaw_toward(0.0, 1.0)));
        assert_eq!(step(-5.0, 0.0, 0.1), Some(yaw_toward(0.0, -1.0)));
        assert_eq!(step(5.0, 0.0, -0.5), Some(yaw_toward(0.0, -1.0)));
        assert_eq!(step(5.0, 0.0, 1.0), None);
        assert_eq!(step(5.0, 1.0, 0.1), None);
    }

    /// A room is whole with its door open or shut, and is not with the door
    /// or a wall gone.
    #[test]
    fn a_hole_in_the_walls_is_told_from_an_open_door() {
        const SEED: u64 = 7;
        let haven = sim_core::terrain::haven(SEED);
        let whole = |walls: usize, door: Option<bool>| {
            let mut core = Box::new(ClientCore::new(SEED, 1, 0));
            let mut buf = [0; protocol::MAX_EVENT_MSG_BYTES];
            let dc = DeployContent::probe_fixture();
            let (n, _) = protocol::encode_event_deploy_defs(&dc, 0, 0, &mut buf).unwrap();
            core.on_stream(&buf[..n]).unwrap();
            core.piece_defs.piece_count = 2;
            core.piece_defs.pieces[0].shape = SHAPE_DOORWAY;
            core.piece_defs.pieces[1].shape = SHAPE_WALL;
            core.piece_defs_have = 2;
            let edges = [
                (682, 682, LOC_EDGE_ZLO),
                (682, 682, LOC_EDGE_XLO),
                (683, 682, LOC_EDGE_XLO),
                (682, 683, LOC_EDGE_ZLO),
            ];
            for (i, (cx, cz, loc)) in edges.into_iter().take(1 + walls).enumerate() {
                let piece = PieceRec {
                    cx,
                    cz,
                    loc,
                    row: u8::from(i > 0),
                    id: 1 + i as u32,
                    bld: 1,
                    sock: sim_core::sock::from_grid(682, 682, cx, cz, loc).unwrap(),
                    ..Default::default()
                };
                let frame = sim_core::build::grid_frame(SEED, &haven, 682, 682);
                let n = protocol::event::encode_event_piece_placed(&piece, &frame, &mut buf);
                core.on_stream(&buf[..n.unwrap()]).unwrap();
            }
            if let Some(open) = door {
                let door = DeployRec {
                    cx: 682,
                    cz: 682,
                    loc: LOC_EDGE_ZLO,
                    row: 2,
                    open,
                    ..DeployRec::default()
                };
                let n = protocol::encode_event_deploy_placed(&door, &mut buf).unwrap();
                core.on_stream(&buf[..n]).unwrap();
            }
            let (x, z) = sim_core::deploy::cell_center(682, 682);
            assert_eq!(core.pieces.entries().len(), 1 + walls);
            unbroken(&core, [x + 0.3, z - 0.4])
        };
        assert!(whole(3, Some(false)) && whole(3, Some(true)));
        assert!(!whole(3, None), "its door is gone");
        assert!(!whole(2, Some(false)), "a wall is gone");
    }
}
