//! The hour on the crown, as the people and the agents who climb for it live
//! it: how long a body lasts up there under the wipe's own storm and night,
//! by what it wears.

mod common;

use server::core::ShardCore;
use server::stats::ShardStats;
use sim_core::limits::TICK_HZ;
use sim_core::works::LAST_LEAD_TICKS;

const SEED: u64 = common::SEED;
const HZ: u64 = TICK_HZ as u64;
/// The walk in: from outside the green to the pad, seconds and metres.
const WALK_S: u64 = 45;
const WALK_M: f32 = 126.0;

const ASH: [&str; 2] = ["item.armor_ash_mask", "item.armor_ash_suit"];

/// A body's hp at the hour (0 dead or down by then), having come onto the
/// pad `lead` seconds before it in `worn`. The last day in the island's
/// worst fel tier, with the wipe's storm and night at theirs. `soaked`: it
/// was out in them the whole time before; else under a roof until it set out.
/// `tonic`: it drinks one halfway through the stand.
fn hp_at_the_hour(worn: &[&str], lead: u64, soaked: bool, tonic: bool) -> u16 {
    let content = common::content();
    let zig = common::haven().ziggurat;
    let (px, pz) = sim_core::kit::to_world(&zig.placed(), 0.0, 0.0);
    let mut core: Box<ShardCore> = common::shard(&content, (px, pz), false, 7);
    let stats = ShardStats::default();
    let w = &mut core.world;
    w.tick = 167 * 3600 * HZ;
    for k in 0..usize::from(w.works_def.count) {
        w.works.w[k].state = sim_core::works::WORK_LIT;
    }
    let def = w.works_def;
    w.works.refresh(&def);
    assert_eq!(w.works.fel_tier(&w.works_def), 2);
    let gear: Vec<_> = worn.iter().map(|id| common::stack(&content, id)).collect();
    let drink = content.item_index("item.charcoal_tonic").unwrap() as usize;
    let drink = core.world.survival.consumable[drink].fel.unsigned_abs();
    // Seconds to the hour, from the storm's first.
    let storm = server::wipe::LAST_STORM_S - LAST_LEAD_TICKS / HZ;
    let night = server::wipe::LAST_NIGHT_S - LAST_LEAD_TICKS / HZ;
    let set_out = storm - lead - WALK_S;
    let first = if soaked { 0 } else { set_out };
    for s in first..storm {
        if s == first {
            core.queue_env(sim_core::weather::STORM, sim_core::weather::KEEP_TIME);
        }
        if s == first.max(storm - night) {
            core.queue_env(sim_core::weather::KEEP_WEATHER, 875);
        }
        for t in 0..HZ {
            core.tick_bare(&stats, |_, _, _| true);
            let haven = core.world.haven;
            let p = core.world.players.iter_mut().find(|p| p.active).unwrap();
            if p.dead || p.wounded || p.hp == 0 {
                return 0;
            }
            let walked = (s as f32 + t as f32 / HZ as f32 - set_out as f32) / WALK_S as f32;
            let back = WALK_M * (1.0 - walked.clamp(0.0, 1.0));
            let (x, z) = sim_core::kit::to_world(&zig.placed(), 0.0, -back);
            p.body = sim_core::movement::Body::at(SEED, &haven, x, z);
            if back < 39.0 {
                let up = zig.floor_y + ((39.0 - back) / 32.0).min(1.0) * 25.0;
                p.body.qy = (up / sim_core::movement::POS_Y_Q) as i32;
            }
            for (slot, g) in gear.iter().enumerate() {
                p.worn[slot] = *g;
            }
            if s == set_out && !soaked {
                (p.wet, p.chill, p.hp) = (0, 0, p.hp_max);
            }
            if tonic && t == 0 && s == storm - lead / 2 {
                p.fel = p.fel.saturating_sub(drink);
            }
        }
    }
    let p = core.world.players.iter().find(|p| p.active).unwrap();
    p.hp
}

/// The whole table, printed: `cargo test -p server --test crown --
/// --ignored --nocapture`. 2026-12-25, hp of 100 at the hour, from under a
/// roof / out in the storm since it broke:
///
/// | on the pad | bare | bare, a tonic | mask | mask and suit | and a tonic |
/// |---|---|---|---|---|---|
/// | 60 s | 91 / 34 | 98 / 41 | 99 / 42 | 99 / 42 | 99 / 42 |
/// | 120 s | 64 / 14 | 68 / 18 | 88 / 38 | 92 / 42 | 92 / 42 |
/// | 180 s | 36 / 0 | 40 / 0 | 64 / 22 | 84 / 42 | 84 / 42 |
/// | 300 s | 0 / 0 | 0 / 0 | 8 / 0 | 62 / 36 | 68 / 42 |
/// | 600 s | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 11 / 11 |
#[test]
#[ignore = "a table to read, six minutes in debug"]
fn the_table() {
    for lead in [60, 120, 180, 300, 600] {
        print!("{lead:4} s");
        for (worn, tonic) in [
            (&ASH[..0], false),
            (&ASH[..0], true),
            (&ASH[..1], false),
            (&ASH[..], false),
            (&ASH[..], true),
        ] {
            let hp = |soaked| hp_at_the_hour(worn, lead, soaked, tonic);
            print!("   {:3} / {:3}", hp(false), hp(true));
        }
        println!();
    }
}

/// The balance the crown stands on: in the mask and the suit a person holds
/// it for the last three minutes and is well enough to fight for it; bare,
/// they live through those three and not through five.
#[test]
fn ash_gear_holds_the_crown_for_the_last_three_minutes() {
    let ash = hp_at_the_hour(&ASH, 180, false, false);
    assert!(ash >= 75, "{ash} hp in ash gear");
    let bare = hp_at_the_hour(&[], 180, false, false);
    assert!((15..=50).contains(&bare), "{bare} hp bare");
    assert_eq!(hp_at_the_hour(&[], 300, false, false), 0, "bare for five");
}

/// An agent's stand is as long as its gear lets it come to the hour whole
/// enough to stay.
#[test]
fn an_agent_s_stand_leaves_it_two_thirds_of_its_health() {
    use server::agent::crown::{STAND_ASH_S, STAND_BARE_S, STAND_MASK_S};
    for (worn, stand) in [
        (&ASH[..0], STAND_BARE_S),
        (&ASH[..1], STAND_MASK_S),
        (&ASH[..], STAND_ASH_S),
    ] {
        let hp = hp_at_the_hour(worn, stand as u64, false, false);
        assert!(hp >= 65, "{hp} hp after {stand} s in {worn:?}");
    }
}
