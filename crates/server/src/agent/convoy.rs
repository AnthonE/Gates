//! A convoy as an agent meets one (`sim_core::convoy`): walking it in, or
//! waiting for it.
//!
//! What it knows is what everybody is told: a banner saying one has set out
//! and on which road ([`told`]), and the roads on its map. Where along the
//! road the column is it reckons from the banner's age and a carrier's pace,
//! as a player would, and from there on by its own eyes. Which side a body
//! takes is its character's ([`Side`]): the Thatchers walk with the convoys
//! and the Millers' hired hands wait for them. Only a crew's guards and its
//! runner go, so a farmer never leaves the fields for it and a home is
//! never left without its founder.

use crate::agent::combat::{lately, shot_at, swung_at};
use crate::agent::gate;
use crate::agent::intent::{yaw_toward, Intent, Look};
use crate::agent::route::Route;
use crate::agent::tracks::{eye_m, Blow, Species, Track, Tracks};
use crate::agent::wiki::Book;
use crate::mind::Why;
use client_core::core::ClientCore;
use protocol::EntityState;
use sim_core::convoy::{road_point, ESCORT_M};
use sim_core::input::BTN_CROUCH;
use sim_core::limits::TICK_HZ;
use sim_core::movement::{POS_XZ_Q, POS_Y_Q};
use sim_core::terrain::{Haven, SideRoad, DEPOT_ROADS, SIDE_ROAD_POINTS};
use sim_core::town::TOWN_ROADS;
use sim_core::yaw_dir;

/// What a body does about a convoy (`convoy = "escort"` or `"ambush"` in its
/// character).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Walks it in to the town, and answers whoever comes at it.
    Escort,
    /// Waits by its road, and takes what it carries.
    Ambush,
}

impl Side {
    pub fn parse(name: &str) -> Option<Side> {
        match name {
            "escort" => Some(Side::Escort),
            "ambush" => Some(Side::Ambush),
            _ => None,
        }
    }
}

/// A column is worth going to this long after its banner: longer than any
/// town road takes it to walk.
pub const COLUMN_SECS: u32 = 15 * 60;
/// What a carrier makes along its road, metres a second, and what this body
/// makes across country.
const COLUMN_MPS: f32 = 2.2;
const RUN_MPS: f32 = 3.5;
/// An ambush is set this long before the column is due, seconds.
const SET_UP_S: f32 = 20.0;
/// The nodes of the road an ambush is laid at: far enough out that the
/// town's guns have no say in it, and not on the ring.
const AMBUSH_NODES: std::ops::RangeInclusive<usize> = 3..=5;
/// How far off the road it waits.
const OFF_ROAD_M: f32 = 12.0;
/// A carrier this near is gone for.
pub const STRIKE_M: f32 = 40.0;
/// How far behind the carrier it walks with an escort keeps, metres: close
/// enough to have all of them in view, and off their heels.
const BESIDE_M: f32 = 5.0;
/// Farther than this behind, it runs.
const HURRY_M: f32 = 12.0;
/// A carrier seen this lately is where the column is.
const SEEN_TICKS: u32 = 5 * TICK_HZ;
/// Due this long ago and not come, or lost sight of this long: it is over.
const LATE_S: f32 = 60.0;
const LOST_TICKS: u32 = 40 * TICK_HZ;
/// Walked beside one this long, it saw it in, whatever ended it.
const SAW_IN_TICKS: u32 = 30 * TICK_HZ;
/// The longest a body gives one.
pub const GOAL_SECS: u32 = COLUMN_SECS;

/// The column out now, as the banner told it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Column {
    /// Its road, among `Haven::roads`, and which way out of town that runs
    /// (`ui::arc::POINTS`).
    road: u8,
    pub point: u8,
    pub since: u32,
}

/// What a convoy's banner says to someone with the map: `by` is
/// `works::WORK_EV_CONVOY`'s, of one setting out.
pub fn told(haven: &Haven, by: u32, tick: u32) -> Option<Column> {
    let road = (DEPOT_ROADS..DEPOT_ROADS + TOWN_ROADS)
        .find(|&r| haven.roads[r].live && road_point(&haven.roads[r]) == by >> 8)?;
    Some(Column {
        road: road as u8,
        point: (by >> 8) as u8,
        since: tick,
    })
}

impl Column {
    pub fn live(&self, tick: u32) -> bool {
        tick.wrapping_sub(self.since) < COLUMN_SECS * TICK_HZ
    }

    fn road<'a>(&self, haven: &'a Haven) -> &'a SideRoad {
        &haven.roads[usize::from(self.road)]
    }

    /// Seconds until it passes node `k` of its road, by the banner's age.
    fn due(&self, haven: &Haven, k: usize, tick: u32) -> f32 {
        let road = self.road(haven);
        let mut m = 0.0;
        for n in k..SIDE_ROAD_POINTS - 1 {
            let ((ax, az), (bx, bz)) = (road.node(n), road.node(n + 1));
            m += (ax - bx).hypot(az - bz);
        }
        m / COLUMN_MPS - tick.wrapping_sub(self.since) as f32 / TICK_HZ as f32
    }

    /// The farthest-out node this body is at before the column, for `side`;
    /// `None` when it is past being met.
    pub fn meet(&self, haven: &Haven, at: [f32; 2], side: Side, tick: u32) -> Option<usize> {
        let (nodes, spare) = match side {
            Side::Escort => (1..=SIDE_ROAD_POINTS - 2, 0.0),
            Side::Ambush => (AMBUSH_NODES, SET_UP_S),
        };
        let road = self.road(haven);
        nodes.rev().find(|&k| {
            let (x, z) = road.node(k);
            let way = (x - at[0]).hypot(z - at[1]) / RUN_MPS;
            self.live(tick) && way + spare <= self.due(haven, k, tick)
        })
    }

    /// The node a carrier at `at` walks to next: the town end of the leg of
    /// road it is on.
    fn toward(&self, haven: &Haven, at: [f32; 2]) -> usize {
        let road = self.road(haven);
        let d = |n: usize| {
            let (x, z) = road.node(n);
            (x - at[0]).hypot(z - at[1])
        };
        // By way of it is hardly longer than the leg itself.
        let detour = |n: usize| {
            let ((ax, az), (bx, bz)) = (road.node(n), road.node(n + 1));
            d(n) + d(n + 1) - (ax - bx).hypot(az - bz)
        };
        (0..SIDE_ROAD_POINTS - 1)
            .min_by(|&a, &b| detour(a).total_cmp(&detour(b)))
            .unwrap_or(0)
    }

    /// Where an ambush lies at node `k`: off the road, on the side `id` picks,
    /// so a crew does not stand in one spot.
    fn hide(&self, haven: &Haven, k: usize, id: u32) -> [f32; 2] {
        let road = self.road(haven);
        let ((x, z), (ox, oz)) = (road.node(k), road.node(k + 1));
        let (dx, dz) = (ox - x, oz - z);
        let len = dx.hypot(dz).max(1.0);
        let off = if id.is_multiple_of(2) {
            OFF_ROAD_M
        } else {
            -OFF_ROAD_M
        };
        // Strung along it too, two metres a body.
        let along = (id % 4) as f32 * 2.0;
        [
            x + (dx * along - dz * off) / len,
            z + (dz * along + dx * off) / len,
        ]
    }
}

/// The nearest carrier its eyes had lately: id, where, how far.
fn carrier(tracks: &Tracks, at: [f32; 2], tick: u32) -> Option<(u32, [f32; 3], f32)> {
    tracks
        .recent(tick, SEEN_TICKS)
        .filter(|t| t.species == Species::CARRIER)
        .map(|t| (t.id, t.pos, (t.pos[0] - at[0]).hypot(t.pos[2] - at[1])))
        .min_by(|a, b| a.2.total_cmp(&b.2))
}

/// Every carrier it has in mind now, where it stands.
pub fn carriers(tracks: &Tracks, tick: u32) -> impl Iterator<Item = [f32; 3]> + '_ {
    tracks
        .recent(tick, SEEN_TICKS)
        .filter(|t| t.species == Species::CARRIER)
        .map(|t| t.pos)
}

/// How wide of a body at `at` this player looks, in metres a metre of the
/// way there: of two bodies on one line, the smaller is the one aimed at.
/// Over the ground only, as a bow is held high for one far off.
fn wide_of(t: &Track, at: [f32; 3]) -> f32 {
    let (fx, fz) = yaw_dir(t.yaw);
    let (dx, dz) = (at[0] - t.pos[0], at[2] - t.pos[2]);
    let along = dx * fx + dz * fz;
    if along <= 0.0 {
        return f32::INFINITY;
    }
    (dx * fz - dz * fx).abs() / along
}

/// Is the blow or shot this player strikes at `tick` at a carrier? One that
/// meets somebody else's body first is at them, and so is a shot that goes as
/// near somebody past the beast: whoever strikes at a raider by the beasts
/// may well be walking them in too. A body of my own side excuses nobody.
/// Asked the once, as it is struck: a moment on the raider may be dead and
/// the helper looking along the road ([`raids`]).
pub fn strikes(t: &Track, tracks: &Tracks, book: &Book, tick: u32) -> bool {
    let now = |at: Option<u32>| at == Some(tick);
    let first =
        |blow: &Blow, c: [f32; 3]| blow.body_m < (c[0] - blow.pos[0]).hypot(c[2] - blow.pos[2]);
    carriers(tracks, tick).any(|c| {
        let swung =
            now(t.last_swing) && swung_at(&t.swing.by(t), book, c, tick) && !first(&t.swing, c);
        let by = t.shot.by(t);
        let wide = wide_of(&by, c);
        let shot = now(t.last_shot)
            && shot_at(&by, c, false, tick)
            && !first(&t.shot, c)
            && !tracks.stood(tick).any(|o| {
                o.id != t.id && o.species != Species::CARRIER && wide_of(&by, o.pos) <= wide
            });
        swung || shot
    })
}

/// Is this player fresh from a blow at a carrier?
pub fn raids(t: &Track, tick: u32) -> bool {
    lately(t.raided, tick)
}

/// What the job wants next.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Go(Intent),
    /// At this carrier.
    Strike(u32),
    Done,
    Fail(Why),
}

/// One convoy met.
#[derive(Clone, Copy, Debug, Default)]
pub struct ConvoyJob {
    node: Option<usize>,
    /// When a carrier was last in view, and how long one has been near.
    seen: Option<u32>,
    beside: u32,
    /// The node of the road the one last seen was making for.
    next: usize,
    struck: bool,
}

impl ConvoyJob {
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        core: &mut ClientCore,
        body: &EntityState,
        tracks: &Tracks,
        route: &mut Route,
        column: Option<Column>,
        side: Side,
        tick: u32,
    ) -> Step {
        let at = [body.qx as f32 * POS_XZ_Q, body.qz as f32 * POS_XZ_Q];
        if let Some((id, pos, d)) = carrier(tracks, at, tick) {
            self.seen = Some(tick);
            if let Some(c) = column {
                self.next = c.toward(core.haven(), [pos[0], pos[2]]);
            }
            self.beside += u32::from(d <= ESCORT_M);
            if side == Side::Ambush {
                if d <= STRIKE_M && tracks.get(id).is_some_and(|t| t.visible) {
                    self.struck = true;
                    return Step::Strike(id);
                }
                // In view and not in reach yet: it is coming.
                return Step::Go(Intent {
                    look: Look::Point(pos),
                    buttons: BTN_CROUCH,
                    ..Intent::IDLE
                });
            }
            let to = [pos[0], pos[2]];
            return match gate::walk(core, body, route, to, BESIDE_M, d > HURRY_M, tick) {
                Some(Ok(intent)) => Step::Go(intent),
                Some(Err(_)) => Step::Go(Intent::walk(yaw_toward(to[0] - at[0], to[1] - at[1]))),
                None => Step::Go(Intent {
                    look: Look::Point([pos[0], pos[1] + 1.0, pos[2]]),
                    ..Intent::IDLE
                }),
            };
        }
        let over = match side {
            _ if self.beside >= SAW_IN_TICKS || self.struck => Step::Done,
            _ => Step::Fail(Why::NotFound),
        };
        // The last of it came in, or it was never told of one.
        let Some(column) = column.filter(|c| c.live(tick)) else {
            return over;
        };
        if let Some(seen) = self.seen {
            if tick.wrapping_sub(seen) >= LOST_TICKS || self.struck {
                return over;
            }
        }
        let haven = *core.haven();
        if self.node.is_none() {
            self.node = column.meet(&haven, at, side, tick);
        }
        let Some(k) = self.node else {
            return over;
        };
        if column.due(&haven, k, tick) < -LATE_S {
            return over;
        }
        let (to, stop) = match side {
            // Out of sight round a rock or behind it: after it, the way it
            // was going.
            Side::Escort if self.seen.is_some() => {
                let (x, z) = column.road(&haven).node(self.next);
                ([x, z], BESIDE_M)
            }
            Side::Escort => {
                let (x, z) = column.road(&haven).node(k);
                ([x, z], BESIDE_M)
            }
            Side::Ambush => (column.hide(&haven, k, core.player_id), 2.0),
        };
        match gate::walk(core, body, route, to, stop, true, tick) {
            Some(Ok(intent)) => Step::Go(intent),
            Some(Err(why)) => Step::Fail(why),
            None => {
                // There: eyes up the road it is coming down.
                let (x, z) = column.road(&haven).node(k + 1);
                let y = body.qy as f32 * POS_Y_Q + eye_m(false);
                Step::Go(Intent {
                    look: Look::Point([x, y, z]),
                    buttons: if side == Side::Ambush { BTN_CROUCH } else { 0 },
                    ..Intent::IDLE
                })
            }
        }
    }
}

/// What a crew says to the island as it sets out, once a convoy: which road,
/// and what it means to do there. `None` for a road with no name.
pub fn call(side: Side, point: u8) -> Option<protocol::ChatText> {
    let road = client::ui::arc::POINTS.get(usize::from(point))?;
    let (before, after) = match side {
        Side::Escort => (
            "We are walking the convoy in on the ",
            " road. Come with us and the credit is split.",
        ),
        Side::Ambush => (
            "That convoy on the ",
            " road carries more than the Gate will miss. Come and help yourselves.",
        ),
    };
    let mut line = [0u8; protocol::CHAT_MAX_BYTES];
    let mut n = 0;
    for b in [before, road, after].iter().flat_map(|s| s.bytes()) {
        *line.get_mut(n)? = b;
        n += 1;
    }
    protocol::ChatText::sanitize(&line[..n])
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_core::works::CONVOY_OUT;

    const SEED: u64 = 20260731;

    /// The banner's compass point picks the one road it can mean, and only
    /// a road the island has.
    #[test]
    fn a_banner_names_a_road_on_the_map() {
        let haven = sim_core::terrain::haven(SEED);
        let mut found = 0;
        for point in 0..8 {
            if let Some(c) = told(&haven, CONVOY_OUT | point << 8, 9) {
                assert_eq!((road_point(c.road(&haven)), c.since), (point, 9));
                assert_eq!(u32::from(c.point), point);
                found += 1;
            }
        }
        assert_eq!(found, 2, "both the town's roads, told apart");
    }

    /// It is met as far out as a body can be first, an ambush never near the
    /// town's guns; and not once it has gone by.
    #[test]
    fn a_convoy_is_met_ahead_of_where_it_is() {
        let haven = sim_core::terrain::haven(SEED);
        let c = (0..8).find_map(|p| told(&haven, p << 8, 0)).unwrap();
        let road = *c.road(&haven);
        let town = [road.node(0).0, road.node(0).1];
        let min = 60 * TICK_HZ;
        let escort = |tick| c.meet(&haven, town, Side::Escort, tick);
        let ambush = |tick| c.meet(&haven, town, Side::Ambush, tick);
        let first = escort(0).unwrap();
        assert!(first >= 4, "it goes out to meet it: node {first}");
        assert!(ambush(0).is_some_and(|k| AMBUSH_NODES.contains(&k)));
        assert!(escort(7 * min).is_some_and(|k| k < first));
        assert_eq!(ambush(9 * min), None, "its ambush nodes are behind it");
        assert_eq!(escort(COLUMN_SECS * TICK_HZ), None);
        // Lost sight of, it is looked for on the way it was going.
        for n in 0..SIDE_ROAD_POINTS - 1 {
            let ((ax, az), (bx, bz)) = (road.node(n), road.node(n + 1));
            let at = [ax + 0.6 * (bx - ax) + 2.0, az + 0.6 * (bz - az)];
            assert_eq!(c.toward(&haven, at), n);
        }
        // From the far shore there is no being first.
        assert_eq!(c.meet(&haven, [200.0, 200.0], Side::Ambush, 6 * min), None);
        for id in 0..8 {
            let [x, z] = c.hide(&haven, 4, id);
            let d = road.dist2(x, z).sqrt();
            assert!((8.0..=14.0).contains(&d), "{d} m off the road");
        }
    }

    /// A raider stands at a beast; a helper behind them swings, then shoots,
    /// down the same line. Only the raider is at the beast, until the helper
    /// has nobody but the beast, or one of my own, in front of them.
    #[test]
    fn who_strikes_at_a_raider_by_the_beasts_is_no_raider() {
        use crate::agent::wiki::{Rules, SOURCES};
        let content = content::Content::from_sources(&SOURCES).unwrap();
        let catalog = crate::net::bake_all(&content).unwrap().catalog;
        let mut book = Book::EMPTY;
        book.learn(&Rules::from_content(&content).unwrap(), &catalog);
        let spear = content.items.iter().find(|i| i.name == "Wooden Spear");
        let spear = content.item_index(&spear.unwrap().id);
        let (raider, helper) = (7, 8);
        let north = yaw_toward(0.0, -1.0);
        let beast = sim_core::mob::mob_id(sim_core::mob::CARRIER_SLOT0);
        let mut tracks = Tracks::new();
        tracks.stand(beast, [0.0; 3], true);
        tracks.stand(raider, [0.0, 0.0, 1.0], true);
        tracks.stand(helper, [0.0, 0.0, 2.5], true);
        for id in [raider, helper] {
            tracks.face(id, north);
            tracks.track_mut(id).unwrap().held = spear;
        }
        let now = |tracks: &Tracks| tracks.get(beast).unwrap().last_seen;
        let struck =
            |tracks: &Tracks, id| strikes(tracks.get(id).unwrap(), tracks, &book, now(tracks));
        let swings = |tracks: &mut Tracks, id| {
            tracks.on_swing(id, now(tracks));
            struck(tracks, id)
        };
        let shoots = |tracks: &mut Tracks, yaw| {
            // A tick on from its last blow.
            tracks.face(helper, north);
            tracks.on_shot(helper, (yaw, 128), 0, 900, now(tracks));
            struck(tracks, helper)
        };
        let stand = |tracks: &mut Tracks, at| {
            tracks.stand(raider, at, true);
            tracks.face(helper, north);
        };
        assert!(swings(&mut tracks, raider));
        assert!(!swings(&mut tracks, helper) && !shoots(&mut tracks, north));
        tracks.spare(raider);
        assert!(shoots(&mut tracks, north), "at one of mine and the beast");
        stand(&mut tracks, [3.0, 0.0, 1.0]);
        tracks.befriend(&protocol::TeamView::NONE);
        assert!(shoots(&mut tracks, north), "only the beast in front");
        // Across the beast from the helper, shot at past its shoulder, and
        // dead before the news of the shot.
        stand(&mut tracks, [0.6, 0.0, -14.0]);
        let past = yaw_toward(0.6, -16.5);
        assert!(!shoots(&mut tracks, past));
        let tick = now(&tracks);
        tracks.on_death(raider, tick);
        assert!(!shoots(&mut tracks, past), "it killed them");
        for _ in 0..TICK_HZ {
            tracks.face(helper, north);
        }
        assert!(shoots(&mut tracks, past), "over the dead");
        // A spear cannot be at somebody that far off, nor a shot square at
        // the beast be for them.
        stand(&mut tracks, [0.6, 0.0, -14.0]);
        assert!(swings(&mut tracks, helper), "a blow at the beast");
        assert!(shoots(&mut tracks, north), "the beast is what it is at");
        // Shot off to the side, and then a look along the beasts.
        assert!(!shoots(&mut tracks, yaw_toward(1.0, 0.0)));
        tracks.face(helper, north);
        assert!(!struck(&tracks, helper));
        // What is held against anybody is what they struck at then.
        let raids = |tracks: &Tracks, tick| raids(tracks.get(helper).unwrap(), tick);
        let tick = now(&tracks);
        assert!(!raids(&tracks, tick));
        tracks.raided(helper, tick);
        assert!(raids(&tracks, tick) && !raids(&tracks, tick + 3 * TICK_HZ));
    }

    #[test]
    fn what_a_crew_calls_fits_a_line() {
        for side in [Side::Escort, Side::Ambush] {
            for point in 0..8 {
                let line = call(side, point).unwrap();
                assert!(line.as_bytes().len() <= protocol::CHAT_MAX_BYTES);
            }
            assert_eq!(call(side, 8), None);
        }
        assert_eq!(Side::parse("escort"), Some(Side::Escort));
        assert_eq!(Side::parse("ambush"), Some(Side::Ambush));
        assert_eq!(Side::parse("neither"), None);
    }
}
