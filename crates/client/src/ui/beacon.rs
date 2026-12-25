//! What the screen says of the island's announced things
//! (`sim_core::beacon`): the toasts, the compass pin, the words over a
//! crate, what each is called and when the coffer's prompt is offered. Pure;
//! `render/beacons.rs` and `render/coffer.rs` draw.

use client_core::arc::ArcView;
use client_core::core::{BEACON_COMING, BEACON_LANDED, BEACON_OPEN, BEACON_SOON};
use protocol::{WireBag, WireBeacon};
use sim_core::beacon::{lands_at, BEACON_COFFER, BEACON_PLANE, BEACON_SIGNAL, BEACON_STAR};
use sim_core::limits::{MAX_BEACONS, TICK_HZ};
use sim_core::movement::POS_XZ_Q;

/// What slot `i`'s container is called, on its prompt and its panel.
pub fn name(i: usize) -> &'static str {
    match i {
        BEACON_COFFER => "COFFER",
        BEACON_STAR => "FALLEN ROCK",
        _ => "SUPPLY CRATE",
    }
}

/// The map's and the compass's picture for slot `i`, and its ink.
pub fn icon(i: usize) -> (&'static str, [f32; 3]) {
    match i {
        BEACON_COFFER => ("map_coffer", [0.45, 0.68, 1.0]),
        BEACON_SIGNAL => ("map_drop", [0.80, 0.52, 1.0]),
        BEACON_STAR => ("map_star", [0.66, 1.0, 0.80]),
        _ => ("map_drop", [1.0, 0.72, 0.18]),
    }
}

/// Whose an opened crate's bag is: the slot whose mark stands over it. A
/// plane's when none does, which is also the one whose mark goes first.
pub fn slot_of(beacons: &[Option<WireBeacon>; MAX_BEACONS], bag: &WireBag) -> usize {
    let near = |b: &WireBeacon| {
        let (dx, dz) = (b.qx - bag.qx, b.qz - bag.qz);
        let m = 1.0 / POS_XZ_Q;
        b.open && (dx as f32).hypot(dz as f32) < m
    };
    beacons
        .iter()
        .position(|b| b.as_ref().is_some_and(near))
        .unwrap_or(BEACON_PLANE)
}

/// Whether slot `i` has its mark on the map and the compass: a star has none
/// until it is down, and is told before that only for the streak.
pub fn marked(i: usize, b: &WireBeacon, tick: f64) -> bool {
    i != BEACON_STAR || stage(i, b, tick) == Stage::Open
}

/// Where an announced crate is in its few minutes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The plane is on its way.
    Coming,
    /// Let go, under its canopy.
    Falling,
    /// Down and shut.
    Locked,
    Open,
}

pub fn stage(i: usize, b: &WireBeacon, tick: f64) -> Stage {
    if i == BEACON_STAR {
        // On this client's own clock, as its streak is.
        if tick < b.at as f64 {
            Stage::Coming
        } else {
            Stage::Open
        }
    } else if b.open {
        Stage::Open
    } else if tick >= lands_at(i, &b.beacon()) as f64 {
        Stage::Locked
    } else if tick < b.at as f64 {
        Stage::Coming
    } else {
        Stage::Falling
    }
}

/// Seconds until `tick_at`, never negative.
fn seconds_to(tick_at: u32, tick: f64) -> f64 {
    ((tick_at as f64 - tick) / TICK_HZ as f64).max(0.0)
}

/// Whole seconds left on the lock, rounded up, so it reads 0:01 until it
/// opens.
pub fn lock_left(b: &WireBeacon, tick: f64) -> u32 {
    seconds_to(b.opens_at, tick).ceil() as u32
}

fn clock(s: u32) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}

/// What it is doing, for the compass, the map and the words over the crate.
/// The countdown runs from the moment the crate is let go: how long is left
/// to get there.
pub fn status(i: usize, b: &WireBeacon, tick: f64) -> String {
    match stage(i, b, tick) {
        Stage::Coming => "INCOMING".into(),
        Stage::Falling | Stage::Locked => format!("OPENS IN {}", clock(lock_left(b, tick))),
        // There is nothing about it to open.
        Stage::Open if i == BEACON_STAR => String::new(),
        Stage::Open => "OPEN".into(),
    }
}

/// The compass pin, short beside its picture as every mark on that row is:
/// how far, and the time left, `340m · 1:12`.
pub fn pin_text(i: usize, b: &WireBeacon, tick: f64, dist_m: f32) -> String {
    let far = super::death::short_distance(dist_m);
    match stage(i, b, tick) {
        Stage::Coming => far,
        Stage::Open if i == BEACON_STAR => far,
        Stage::Falling | Stage::Locked => format!("{far} · {}", clock(lock_left(b, tick))),
        Stage::Open => format!("{far} · OPEN"),
    }
}

/// The toast as slot `slot` changes (`ClientCore::pop_beacon_event`), if that
/// change is one the island is told of.
pub fn toast(slot: u8, what: u8, b: &WireBeacon, tick: f64) -> Option<String> {
    let (x, _, z) = b.beacon().pos();
    let cell = super::map::grid_label(x, z);
    if slot as usize == BEACON_COFFER {
        return match what {
            // Its count begins the moment it is forced: it is never coming.
            BEACON_LANDED | BEACON_SOON => Some(format!(
                "THE COFFER ON THE ZIGGURAT IS OPENING  ·  {}",
                clock(lock_left(b, tick))
            )),
            BEACON_OPEN => Some("THE COFFER ON THE ZIGGURAT IS OPEN".into()),
            _ => None,
        };
    }
    if slot as usize == BEACON_STAR {
        return (what == BEACON_LANDED).then(|| format!("SOMETHING HAS FALLEN IN {cell}"));
    }
    match what {
        BEACON_COMING if slot as usize == BEACON_SIGNAL => {
            Some(format!("SOMEBODY HAS CALLED A PLANE TO {cell}"))
        }
        BEACON_COMING => Some(format!("A PLANE IS CROSSING  ·  IT DROPS IN {cell}")),
        BEACON_LANDED => Some(format!("THE CRATE IS DOWN IN {cell}")),
        BEACON_OPEN => Some(format!("THE CRATE IN {cell} IS OPEN")),
        _ => None,
    }
}

/// What a player beside the coffer is offered, `None` while it counts or
/// stands open: the words over it say the one, and its bag is the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coffer {
    /// As far as this client can tell. It may be resting, which only the
    /// shard knows, and the shard's refusal says so.
    Force,
    /// Too early in the wipe, or the crown's day.
    Cold,
}

pub fn coffer(arc: &ArcView, mark: Option<&WireBeacon>, tick: f64) -> Option<Coffer> {
    let finale = arc.known().map(|(_, w)| &w.def).find(|d| d.is_finale());
    let now = tick.max(0.0) as u64;
    match mark {
        Some(_) => None,
        None if sim_core::beacon::coffer_wakes(arc.act(), finale, now, now) => Some(Coffer::Force),
        None => Some(Coffer::Cold),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_core::core::BEACON_GONE;

    #[test]
    fn it_says_where_and_how_long_at_every_stage() {
        let mut b = WireBeacon {
            at: 9_000,
            qx: 68_266,
            qy: 1_500,
            qz: 68_266,
            ..WireBeacon::default()
        };
        let down = lands_at(0, &b.beacon()) as u32;
        b.opens_at = down + 120 * TICK_HZ;
        let at = |t: u32| (stage(0, &b, t as f64), status(0, &b, t as f64));
        assert_eq!(at(8_999), (Stage::Coming, "INCOMING".into()));
        // 225 m at 3 m/s, then the lock.
        assert_eq!(at(9_000), (Stage::Falling, "OPENS IN 3:15".into()));
        assert_eq!(at(down), (Stage::Locked, "OPENS IN 2:00".into()));
        assert_eq!(at(b.opens_at - 1), (Stage::Locked, "OPENS IN 0:01".into()));
        assert_eq!(
            pin_text(0, &b, (down + 48 * TICK_HZ) as f64, 340.2),
            "340m · 1:12"
        );
        let cell = super::super::map::grid_label(2_048.0, 2_048.0);
        let coming = toast(0, BEACON_COMING, &b, 0.0).unwrap();
        assert!(!cell.is_empty() && coming.ends_with(&cell), "{coming}");
        let called = toast(BEACON_SIGNAL as u8, BEACON_COMING, &b, 0.0).unwrap();
        assert_eq!(called, format!("SOMEBODY HAS CALLED A PLANE TO {cell}"));
        assert_eq!(toast(0, BEACON_GONE, &b, 0.0), None);
        b.open = true;
        assert_eq!(status(0, &b, 0.0), "OPEN");
    }

    #[test]
    fn the_coffer_counts_from_the_first_tick_and_names_itself() {
        let i = BEACON_COFFER;
        let mut b = WireBeacon {
            at: 9_000,
            opens_at: 9_000 + 900 * TICK_HZ,
            qx: 68_266,
            qz: 68_266,
            ..WireBeacon::default()
        };
        assert_eq!(stage(i, &b, 9_000.0), Stage::Locked);
        assert_eq!(status(i, &b, 9_000.0), "OPENS IN 15:00");
        let say = |what, t: u32| toast(i as u8, what, &b, t as f64);
        assert_eq!(say(BEACON_COMING, 8_990), None);
        assert_eq!(
            say(BEACON_LANDED, 9_000).unwrap(),
            "THE COFFER ON THE ZIGGURAT IS OPENING  ·  15:00"
        );
        assert!(say(BEACON_SOON, b.opens_at - 60 * TICK_HZ)
            .unwrap()
            .ends_with("1:00"));
        // The bag under its mark is the coffer's; one elsewhere a plane's.
        b.open = true;
        let mut bag = WireBag {
            qx: b.qx,
            qz: b.qz,
            ..WireBag::default()
        };
        let mut all = [None; MAX_BEACONS];
        all[i] = Some(b);
        assert_eq!(name(slot_of(&all, &bag)), "COFFER");
        bag.qx += (4.0 / POS_XZ_Q) as i32;
        assert_eq!(name(slot_of(&all, &bag)), "SUPPLY CRATE");
    }

    /// The prompt goes by the arc this client was sent.
    #[test]
    fn the_coffer_is_cold_in_act_one_and_on_the_last_day() {
        use sim_core::works::{ACT_FINALE, WORK_OPEN};
        let mut arc = ArcView {
            count: 2,
            ..ArcView::default()
        };
        for (w, act) in arc.works.iter_mut().zip([2, ACT_FINALE]) {
            (w.known, w.def.act) = (true, act);
        }
        (arc.works[1].def.opens_at, arc.works[1].def.fallback_at) = (5_000, 9_000);
        assert_eq!(coffer(&arc, None, 100.0), Some(Coffer::Cold));
        arc.works[0].state = WORK_OPEN;
        assert_eq!(coffer(&arc, None, 100.0), Some(Coffer::Force));
        assert_eq!(coffer(&arc, None, 5_000.0), Some(Coffer::Cold));
        assert_eq!(coffer(&arc, Some(&WireBeacon::default()), 100.0), None);
    }

    #[test]
    fn a_star_is_said_and_marked_once_it_is_down() {
        let i = BEACON_STAR;
        let b = WireBeacon {
            at: 9_000,
            opens_at: 9_000,
            open: true, // the shard's word can be ahead of this clock
            ..WireBeacon::default()
        };
        assert!(!marked(i, &b, 8_999.0) && marked(i, &b, 9_000.0));
        assert_eq!(status(i, &b, 9_000.0), "");
        assert_eq!(pin_text(i, &b, 9_000.0, 340.2), "340m");
        let say = |what| toast(i as u8, what, &b, 9_000.0);
        assert!(say(BEACON_LANDED)
            .unwrap()
            .starts_with("SOMETHING HAS FALLEN IN "));
        assert_eq!((say(BEACON_COMING), say(BEACON_OPEN)), (None, None));
    }
}
