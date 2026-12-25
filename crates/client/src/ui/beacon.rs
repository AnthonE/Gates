//! What the screen says of the island's announced things
//! (`sim_core::beacon`): the toasts, the compass pin, the words over the
//! crate and the crate's name in a prompt. Pure; `render/beacons.rs` draws.

use client_core::core::{BEACON_COMING, BEACON_LANDED, BEACON_OPEN};
use protocol::WireBeacon;
use sim_core::beacon::{lands_at, BEACON_PLANE};
use sim_core::limits::TICK_HZ;

/// What a supply crate is called, on its prompt, its panel and the compass.
pub const CRATE_NAME: &str = "SUPPLY CRATE";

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

pub fn stage(b: &WireBeacon, tick: f64) -> Stage {
    if b.open {
        Stage::Open
    } else if tick < b.at as f64 {
        Stage::Coming
    } else if tick < lands_at(&b.beacon()) as f64 {
        Stage::Falling
    } else {
        Stage::Locked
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
pub fn status(b: &WireBeacon, tick: f64) -> String {
    match stage(b, tick) {
        Stage::Coming => "INCOMING".into(),
        Stage::Falling | Stage::Locked => format!("OPENS IN {}", clock(lock_left(b, tick))),
        Stage::Open => "OPEN".into(),
    }
}

/// The compass pin, short beside its picture as every mark on that row is:
/// how far, and the time left, `340m · 1:12`.
pub fn pin_text(b: &WireBeacon, tick: f64, dist_m: f32) -> String {
    let far = super::death::short_distance(dist_m);
    match stage(b, tick) {
        Stage::Coming => far,
        Stage::Falling | Stage::Locked => format!("{far} · {}", clock(lock_left(b, tick))),
        Stage::Open => format!("{far} · OPEN"),
    }
}

/// The toast as slot `slot` changes (`ClientCore::pop_beacon_event`), if that
/// change is one the island is told of.
pub fn toast(slot: u8, what: u8, b: &WireBeacon) -> Option<String> {
    if slot as usize != BEACON_PLANE {
        return None;
    }
    let (x, _, z) = b.beacon().pos();
    let cell = super::map::grid_label(x, z);
    match what {
        BEACON_COMING => Some(format!("A PLANE IS CROSSING  ·  IT DROPS IN {cell}")),
        BEACON_LANDED => Some(format!("THE CRATE IS DOWN IN {cell}")),
        BEACON_OPEN => Some(format!("THE CRATE IN {cell} IS OPEN")),
        _ => None,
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
        let down = lands_at(&b.beacon()) as u32;
        b.opens_at = down + 120 * TICK_HZ;
        let at = |t: u32| (stage(&b, t as f64), status(&b, t as f64));
        assert_eq!(at(8_999), (Stage::Coming, "INCOMING".into()));
        // 225 m at 3 m/s, then the lock.
        assert_eq!(at(9_000), (Stage::Falling, "OPENS IN 3:15".into()));
        assert_eq!(at(down), (Stage::Locked, "OPENS IN 2:00".into()));
        assert_eq!(at(b.opens_at - 1), (Stage::Locked, "OPENS IN 0:01".into()));
        assert_eq!(
            pin_text(&b, (down + 48 * TICK_HZ) as f64, 340.2),
            "340m · 1:12"
        );
        let cell = super::super::map::grid_label(2_048.0, 2_048.0);
        let coming = toast(0, BEACON_COMING, &b).unwrap();
        assert!(!cell.is_empty() && coming.ends_with(&cell), "{coming}");
        assert_eq!(toast(0, BEACON_GONE, &b), None);
        b.open = true;
        assert_eq!(status(&b, 0.0), "OPEN");
    }
}
