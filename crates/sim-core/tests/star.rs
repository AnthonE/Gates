//! The falling star (`beacon.rs`): some nights, only while the work that
//! promises it holds, on ground a crate could lie on, and open from the first.

use sim_core::backpack::{BackpackContent, SUPPLY_OWNER};
use sim_core::beacon::{self, StarDef, BEACON_STAR, STAR_LEAD};
use sim_core::gather::GatherContent;
use sim_core::limits::DAY_TICKS;
use sim_core::loot::{LootContent, LootEntryDef, LootTableDef, LOOT_STAR};
use sim_core::world::{is_night, Command, World};

const SEED: u64 = 20260731;
const DEF: StarDef = StarDef {
    nights: 3,
    unlock: 1,
    container: LOOT_STAR as u8,
};

fn world() -> World {
    let mut w = World::new(SEED);
    w.gather = GatherContent::probe_fixture();
    w.backpack = BackpackContent::probe_fixture();
    w.backpack.base_ticks = 9_000;
    w.loot = LootContent::EMPTY;
    let t = &mut w.loot.tables[LOOT_STAR];
    *t = LootTableDef::INERT;
    t.entries[0] = LootEntryDef {
        item: 1,
        weight: 1,
        count_min: 2,
        count_max: 2,
    };
    (t.len, t.total_weight, t.rolls_min, t.rolls_max, t.hits) = (1, 1, 1, 1, 1);
    w.beacon_def.star = DEF;
    w.arc.salt = 3;
    w.works.unlocks = 1;
    w.tick(&[Command::Join { id: 1 }]);
    w
}

/// Every announcement tick of the first `nights` nights, on an untouched
/// day clock.
fn falls(salt: u64, nights: u64) -> Vec<u64> {
    (0..nights * DAY_TICKS)
        .filter(|&t| beacon::star_falls(&DEF, SEED, salt, t).is_some())
        .collect()
}

#[test]
fn about_one_night_in_three_in_the_middle_of_the_dark() {
    let a = falls(3, 240);
    assert!((55..=105).contains(&a.len()), "{} in 240 nights", a.len());
    // A night is an eighth of the day: a quarter of it is clear either side.
    let edge = DAY_TICKS / 8 / 4 - STAR_LEAD;
    for t in &a {
        let lands = t + STAR_LEAD;
        assert!(is_night(*t) && is_night(lands - edge) && is_night(lands + edge));
    }
    for w in a.windows(2) {
        assert!(w[1] - w[0] > DAY_TICKS / 2, "two in one night");
    }
    assert_ne!(a, falls(4, 240), "the public seed alone tells the night");
}

#[test]
fn it_lands_open_on_good_ground_and_only_while_the_lamps_burn() {
    let nights = falls(3, 40);
    let mut landed = 0;
    for &t in &nights {
        let mut w = world();
        w.works.unlocks = 0;
        w.tick = t;
        w.tick(&[]);
        assert!(!w.beacons.b[BEACON_STAR].live(), "it fell with no lamp lit");
        w.works.unlocks = 1;
        w.tick = t;
        w.tick(&[]);
        let b = w.beacons.b[BEACON_STAR];
        if !b.live() {
            continue; // no draw found ground for it
        }
        landed += 1;
        let (x, _, z) = b.pos();
        assert!(b.sane() && b.told());
        assert!(!sim_core::terrain::build_reserved(&w.haven, x, z, 19.0));
        assert!(sim_core::terrain::ground_slope(SEED, &w.haven, x, z) < 0.4);
        assert_eq!((b.at, b.opens_at), (t + STAR_LEAD, t + STAR_LEAD));
        assert_eq!(beacon::lands_at(BEACON_STAR, &b), b.at);
        assert_eq!(beacon::plane_at(BEACON_STAR, &b, b.at as f64), None);
        w.tick = b.at - 1;
        w.tick(&[]);
        assert_eq!(w.beacons.b[BEACON_STAR].bag, 0);
        w.tick(&[]);
        let bags = w.backpacks.entries();
        assert_eq!(bags.iter().filter(|b| b.owner == SUPPLY_OWNER).count(), 1);
    }
    assert!(landed + 1 >= nights.len() && landed > 5, "{landed}");
}
