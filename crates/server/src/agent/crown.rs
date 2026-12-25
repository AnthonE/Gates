//! The wipe's last day for an agent player (`sim_core::works`, the finale):
//! what it carries up to be put in, whose turn it is to go up for the hour,
//! when it sets out and where it stands. The way up is `lore::ClimbJob`;
//! the feed is `gate::WorkJob`; when to do either is its mind's, and the
//! scripted policy's turn is dealt here.
//!
//! **People first.** The pad is for whoever climbs, and seventy-five agents
//! would fill it. So of all the agents the shard has named only one in
//! [`CLIMB_SHARE`] takes a turn, the same ones by every agent's own count,
//! and in the last [`PAD_QUIET_S`] nobody else goes up to feed it either.
//! What it is or what comes of it an agent does not say, in chat or to its
//! mind (`WORLD.md` §11.3): it gives a name, a state and a time.

use crate::agent::stash::carried;
use client_core::arc::WorkView;
use client_core::core::ClientCore;
use protocol::EntityState;
use sim_core::blight::{HOT_WANDER, HOT_ZIGGURAT};
use sim_core::limits::TICK_HZ;
use sim_core::movement::{POS_XZ_Q, POS_Y_Q};
use sim_core::works::{TAKEN_TICKS, WORK_COUNTDOWN, WORK_LIT, WORK_OPEN};

/// One agent online in this many climbs for the hour: a quarter, so that
/// with some of them busy it is still under a third of those free to go.
pub const CLIMB_SHARE: usize = 4;
/// This long before the hour the pad is for those standing on it: only an
/// agent whose turn it is still climbs to feed it, seconds.
pub const PAD_QUIET_S: f32 = 600.0;
/// The longest before the hour it sets out, seconds.
pub const CALL_S: f32 = 900.0;
/// How long before the hour it steps onto the pad, by what it wears:
/// nothing against the green, the mask, the mask and the suit. Measured
/// (`tests/crown.rs`): each comes to the hour with three quarters of its
/// health, had it been under a roof when it set out.
pub const STAND_BARE_S: f32 = 90.0;
pub const STAND_MASK_S: f32 = 150.0;
pub const STAND_ASH_S: f32 = 240.0;
/// Outside the ziggurat's hot spot, metres from its middle: where one that
/// is early waits.
pub const WAIT_M: f32 = HOT_ZIGGURAT.0 * (1.0 + HOT_WANDER) + 10.0;
/// From there up onto the pad, seconds, and what a run across the island
/// makes good of a straight line, metres a second.
const CLIMB_S: f32 = 45.0;
const RUN_MPS: f32 = 3.5;
/// To spare on the way, seconds.
const SLACK_S: f32 = 45.0;
/// Of powder or fuel, the least worth the climb: what the fuel stall sells
/// at a time. A part or a draught is worth it by itself.
const LOAD: u32 = 50;
pub const POWDER: &str = "Gunpowder";
const FUEL: &str = "Low Grade Fuel";

/// The finale while it is awake, open or fed: its row and the seconds left
/// to its hour.
pub fn awake(core: &ClientCore) -> Option<(usize, &WorkView, f32)> {
    let (k, w) = core.arc.known().find(|(_, w)| w.def.is_finale())?;
    let left = (w.def.fallback_at as f64 - core.server_tick_est()) / f64::from(TICK_HZ);
    let up = matches!(w.state, WORK_OPEN | WORK_COUNTDOWN) && left > 0.0;
    up.then_some((k, w, left as f32))
}

/// Whether the crown has gone with this body on it (`Player::taken`, as this
/// client can tell): it stays where the whole island is watching it rise
/// from. The shard says the crown is lit up to a sweep after its hour, so a
/// fed one counts from the hour itself.
pub fn took(core: &ClientCore, body: &EntityState) -> bool {
    let Some((_, w)) = core.arc.known().find(|(_, w)| w.def.is_finale()) else {
        return false;
    };
    let since = core.server_tick_est() - w.def.fallback_at as f64;
    w.def.ends
        && matches!(w.state, WORK_COUNTDOWN | WORK_LIT)
        && (0.0..TAKEN_TICKS as f64).contains(&since)
        && sim_core::monument::on_crown(
            &core.haven().ziggurat,
            body.qx as f32 * POS_XZ_Q,
            body.qy as f32 * POS_Y_Q,
            body.qz as f32 * POS_XZ_Q,
        )
}

/// Whether `me` is one of the agents whose turn it is: the first quarter of
/// all the shard has named, in an order every one of them deals the same.
/// Alone or nearly, it is its own turn.
pub fn my_turn(core: &ClientCore, me: u32) -> bool {
    turn_of(me, core.agents().count(), |me| {
        crate::agent::greet::turn(me, core.agents(), 0, b"up")
    })
}

fn turn_of(me: u32, agents: usize, place: impl Fn(u32) -> usize) -> bool {
    place(me) < (agents / CLIMB_SHARE).max(1)
}

/// How long before the hour it stands on the pad, in what it wears now.
pub fn stand_s(core: &ClientCore) -> f32 {
    let wears = |name: &str| {
        core.worn
            .iter()
            .any(|s| s.count > 0 && core.catalog.name(usize::from(s.item)) == name.as_bytes())
    };
    match (wears("Ash Mask"), wears("Ash Suit")) {
        (true, true) => STAND_ASH_S,
        (true, false) => STAND_MASK_S,
        _ => STAND_BARE_S,
    }
}

/// From `d` metres off, time to set out for the pad with `left` seconds to
/// the hour, and still time to get there. One in the green already and early
/// is not called: it would wait in it.
pub fn set_out(d: f32, left: f32, stand: f32) -> bool {
    let way = (d - WAIT_M).max(0.0) / RUN_MPS + CLIMB_S;
    let soon = d < HOT_ZIGGURAT.0 && early(left, stand);
    left <= CALL_S && left <= way + stand + SLACK_S && left > way && !soon
}

/// Early: it waits outside the green until its stand begins.
pub fn early(left: f32, stand: f32) -> bool {
    left > stand + CLIMB_S
}

/// Where on the pad agent `id` stands, in the ziggurat's own metres: a five
/// by five grid clear of the broken blocks, so a crowd is not one body.
pub fn spot(id: u32) -> (f32, f32) {
    let k = (id.wrapping_mul(0x9e37_79b9) >> 16) % 25;
    ((k % 5) as f32 * 1.8 - 3.6, (k / 5) as f32 * 1.8 - 3.6)
}

/// The quota line a body carries a climb's worth of, if any: what an agent
/// takes up there. `keep_powder`: its powder is its own charges' first.
pub fn load(core: &ClientCore, w: &WorkView, keep_powder: bool) -> Option<u8> {
    if w.state != WORK_OPEN {
        return None;
    }
    let lines = w.def.inputs.iter().zip(w.got.iter());
    for (i, (input, got)) in lines.take(usize::from(w.def.n_inputs)).enumerate() {
        let left = input.need.saturating_sub(*got);
        let name = core.catalog.name(usize::from(input.item));
        if left == 0 || (keep_powder && name == POWDER.as_bytes()) {
            continue;
        }
        let loose = [POWDER, FUEL].iter().any(|n| n.as_bytes() == name);
        let batch = if loose { LOAD } else { 1 };
        if carried(core, input.item) >= batch.min(left) {
            return Some(i as u8);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With seventy-five agents online, under a third of those free to go
    /// take a turn even with twenty of them busy; every agent counts the
    /// same ones; and one alone still goes.
    #[test]
    fn a_quarter_of_the_agents_take_a_turn_and_all_agree_who() {
        let ids: Vec<u32> = (0..75)
            .map(|s| protocol::player_id(1 + s % 7, s as usize))
            .collect();
        let place = |me| crate::agent::greet::turn(me, ids.iter().copied(), 0, b"up");
        let go = ids.iter().filter(|&&id| turn_of(id, ids.len(), place));
        let n = go.count();
        assert_eq!(n, 18);
        assert!(n * 3 <= 75 - 20);
        assert!(turn_of(ids[0], 1, |_| 0));
    }

    /// It sets out once the way and its stand are what is left, never more
    /// than a quarter of an hour ahead, and not once it could not make it.
    #[test]
    fn it_sets_out_in_time_and_not_for_a_climb_it_cannot_make() {
        let near = |left| set_out(300.0, left, STAND_BARE_S);
        assert!(!near(600.0), "ten minutes early for a two-minute walk");
        assert!(near(220.0));
        assert!(!near(60.0), "it would be on the stairs at the hour");
        assert!(set_out(3000.0, 890.0, STAND_BARE_S), "across the island");
        assert!(!set_out(3000.0, 1200.0, STAND_BARE_S));
        let below = |left| set_out(40.0, left, STAND_BARE_S);
        assert!(!below(170.0), "it would wait in the green");
        assert!(below(130.0));
        assert!(early(400.0, STAND_BARE_S) && !early(130.0, STAND_BARE_S));
    }

    #[test]
    fn everyone_s_place_is_on_the_pad() {
        for id in 0..500 {
            let (x, z) = spot(id);
            assert!(x.abs() <= 3.7 && z.abs() <= 3.7);
        }
    }
}
