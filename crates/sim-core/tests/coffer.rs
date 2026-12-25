//! The ziggurat's coffer (`beacon.rs`): anyone on the summit may force it
//! once act II has begun, it opens a fixed while later for anybody, rests,
//! and never counts into the crown's day.

use sim_core::backpack::{BackpackContent, SUPPLY_OWNER};
use sim_core::beacon::{self, CofferDef, BEACON_COFFER, COFFER_SPOT, OP_CRACK, SPENT};
use sim_core::fmath::fabs;
use sim_core::gather::{GatherContent, ItemStack};
use sim_core::limits::{INV_SLOTS, TICK_HZ};
use sim_core::loot::{LootContent, LootEntryDef, LootTableDef, LOOT_ELITE};
use sim_core::monument;
use sim_core::movement::Body;
use sim_core::spot;
use sim_core::works::{
    WorkDef, WorksContent, ACT_FINALE, REFUSE_A_COFFER, REFUSE_A_COUNTING, REFUSE_A_KIND,
    REFUSE_A_REACH, WORK_OPEN, WORK_SEALED,
};
use sim_core::world::{Command, World, EV_ARC_DID, EV_ARC_REFUSED, EV_TRUST};

const SEED: u64 = 20260731;
const COUNT: u64 = 600;
const REST: u64 = 1_500;
const HOUR: u64 = 3_600 * TICK_HZ as u64;

fn pays(item: u16) -> LootTableDef {
    let mut t = LootTableDef::INERT;
    t.entries[0] = LootEntryDef {
        item,
        weight: 1,
        count_min: 2,
        count_max: 2,
    };
    (t.len, t.total_weight, t.rolls_min, t.rolls_max, t.hits) = (1, 1, 1, 1, 1);
    t
}

/// Two players, the first at the coffer, in act II of a week that ends with
/// a finale.
fn world() -> World {
    let mut w = World::new(SEED);
    w.gather = GatherContent::probe_fixture();
    w.backpack = BackpackContent::probe_fixture();
    w.backpack.base_ticks = 9_000;
    w.loot = LootContent::EMPTY;
    w.loot.tables[LOOT_ELITE] = pays(1);
    w.beacon_def.coffer = CofferDef {
        count: COUNT,
        rest: REST,
        container: LOOT_ELITE as u8,
        rolls: 2,
    };
    let mut wc = WorksContent::EMPTY;
    wc.count = 2;
    wc.defs[0] = WorkDef {
        act: 2,
        fallback_at: 10_000 * HOUR,
        ..WorkDef::default()
    };
    wc.defs[1] = WorkDef {
        act: ACT_FINALE,
        opens_at: 144 * HOUR,
        fallback_at: 168 * HOUR,
        countdown: 24 * HOUR,
        ..WorkDef::default()
    };
    w.works_def = wc;
    w.works.w[0].state = WORK_OPEN;
    w.arc.salt = 3;
    w.tick(&[Command::Join { id: 1 }, Command::Join { id: 2 }]);
    climb(&mut w, 0);
    w.tick = 10_000;
    w
}

/// Stand player `i` beside the coffer, on the summit.
fn climb(w: &mut World, i: usize) {
    let (x, y, z) = spot::world(&w.haven, &COFFER_SPOT).expect("this seed has a ziggurat");
    let mut b = Body::at(w.seed, &w.haven, x - 1.0, z);
    b.qy = sim_core::movement::quant_y(y);
    w.players[i].body = b;
}

const CRACK: Command = Command::Arc {
    id: 1,
    op: OP_CRACK,
    target: 0,
    arg: 0,
};

/// Press at the coffer: the refusal, or `None` when it took. What the shard
/// tells a client beforehand (`World::coffer_cold`) has to have been true.
fn press(w: &mut World) -> Option<u32> {
    let cold = w.coffer_cold();
    w.tick(&[CRACK]);
    let of = |code: u8| w.events.entries().iter().find(move |e| e.code == code);
    let did = of(EV_ARC_DID).map(|e| (e.a, e.b, e.c));
    let no = of(EV_ARC_REFUSED).map(|e| (e.a, e.b, e.c));
    match no {
        Some((a, code, c)) => {
            assert_eq!((a, c, did), (1, (OP_CRACK as u32) << 8, None));
            assert!(code != REFUSE_A_COFFER || cold > 0);
            Some(code)
        }
        None => {
            assert_eq!(did, Some((1, OP_CRACK as u32, 0)));
            assert_eq!(cold, 0);
            None
        }
    }
}

fn skip_to(w: &mut World, t: u64) {
    w.tick = t;
    w.tick(&[]);
}

#[test]
fn it_stands_on_the_summit_clear_of_the_crown_and_of_the_stairs() {
    let mut found = 0;
    for seed in [SEED, 1, 2, 3, 42, 9001] {
        let w = World::new(seed);
        let z = w.haven.ziggurat;
        assert_eq!(z.live, spot::world(&w.haven, &COFFER_SPOT).is_some());
        let Some((x, y, wz)) = spot::world(&w.haven, &COFFER_SPOT) else {
            continue;
        };
        found += 1;
        assert!(monument::on_crown(&z, x, y, wz));
        assert!(fabs(monument::ground(&z, 0, x, wz, y, 0.3) - y) < 0.01);
        assert!(!monument::blocks(&z, 0, x, wz, y, 0.6, 1.8), "seed {seed}");
        // A body forces it from its own floor, and the terminal in the
        // middle is out of its reach.
        let (dx, dz) = (x - z.x, wz - z.z);
        assert!((dx * dx + dz * dz).sqrt() > beacon::COFFER_REACH_M + 3.0);
    }
    assert!(found > 0);
}

#[test]
fn it_counts_down_whoever_leaves_opens_on_its_tick_and_anybody_empties_it() {
    let mut w = world();
    let quiet = w.state_hash();
    assert_eq!(press(&mut w), None);
    let b = w.beacons.b[BEACON_COFFER];
    assert_eq!(b.opens_at, b.at + COUNT);
    assert!(b.told() && b.sane());
    assert_ne!(w.state_hash(), quiet);
    assert_eq!(press(&mut w), Some(REFUSE_A_COUNTING));
    // Whoever started it is gone; it counts on.
    w.tick(&[Command::Leave { id: 1 }]);
    skip_to(&mut w, b.opens_at - 1);
    assert_eq!(w.beacons.b[BEACON_COFFER].bag, 0);
    w.tick(&[]);
    let bags = w.backpacks.entries();
    let bag = *bags.iter().find(|b| b.owner == SUPPLY_OWNER).expect("open");
    assert_eq!((bag.items[0].item, bag.items[0].count), (1, 4), "two rolls");
    assert_eq!(w.beacons.b[BEACON_COFFER].bag, bag.id);
    // Its mark stands as long as the bag, however long the plane's would.
    skip_to(&mut w, (b.opens_at + 3_000).next_multiple_of(30));
    assert!(w.beacons.b[BEACON_COFFER].told());
    w.players[1].inv = [ItemStack::default(); INV_SLOTS];
    climb(&mut w, 1);
    w.tick(&[Command::Loot { id: 2 }]);
    assert_eq!(w.players[1].inv[0].item, 1);
    let trust = w.events.entries().iter().any(|e| e.code == EV_TRUST);
    assert!(!trust, "it is nobody's, so nobody was robbed");
}

#[test]
fn it_rests_after_it_is_emptied_and_a_restart_does_not_wake_it() {
    let mut w = world();
    assert_eq!(press(&mut w), None);
    let b = w.beacons.b[BEACON_COFFER];
    skip_to(&mut w, b.opens_at);
    w.tick(&[Command::Loot { id: 1 }]);
    for _ in 0..30 {
        w.tick(&[]);
    }
    assert_eq!(w.beacons.b[BEACON_COFFER].bag, SPENT);
    assert!(!w.beacons.b[BEACON_COFFER].told());
    assert_eq!(press(&mut w), Some(REFUSE_A_COFFER));

    let mut blob = vec![0u8; sim_core::worldsave::WORLD_SAVE_MAX_BYTES];
    let n = w.save_world(&mut blob).unwrap();
    let mut c = world();
    c.load(&blob[..n]).unwrap();
    assert_eq!(c.beacons, w.beacons);

    skip_to(&mut w, b.opens_at + REST - 30);
    assert_eq!(w.coffer_cold() as u64, b.opens_at + REST);
    assert_eq!(press(&mut w), Some(REFUSE_A_COFFER));
    skip_to(&mut w, (b.opens_at + REST).next_multiple_of(30));
    assert_eq!(press(&mut w), None);
}

#[test]
fn not_from_below_not_in_act_one_and_not_where_none_is_armed() {
    let mut w = world();
    let up = w.players[0].body;
    let (x, y, z) = spot::world(&w.haven, &COFFER_SPOT).unwrap();
    w.players[0].body = Body::at(w.seed, &w.haven, x - 3.0, z);
    w.players[0].body.qy = sim_core::movement::quant_y(y);
    assert_eq!(press(&mut w), Some(REFUSE_A_REACH));
    w.players[0].body = up;
    w.players[0].body.qy = sim_core::movement::quant_y(y - 5.0);
    assert_eq!(press(&mut w), Some(REFUSE_A_REACH));
    w.players[0].body = up;
    w.works.w[0].state = WORK_SEALED;
    assert_eq!(press(&mut w), Some(REFUSE_A_COFFER));
    w.works.w[0].state = WORK_OPEN;
    w.beacon_def.coffer.count = 0;
    assert_eq!(press(&mut w), Some(REFUSE_A_KIND));
}

/// Whatever the wipe's length, and wherever its schedule puts the hour: the
/// last count is over before the crown's day begins.
#[test]
fn it_is_over_before_the_crowns_day_whatever_the_wipe() {
    for wipe_h in [72u64, 168, 400] {
        let mut w = world();
        w.works_def.fit(168, wipe_h as u32);
        w.works_def.end_at(wipe_h * HOUR);
        let (_, d) = w.works_def.finale().unwrap();
        let (opens, hour) = (d.opens_at, d.fallback_at);
        assert!(opens > 0 && opens < hour);
        w.tick = opens - COUNT;
        assert_eq!(press(&mut w), Some(REFUSE_A_COFFER), "{wipe_h} h");
        for t in [opens, hour - 1, hour, hour + 60] {
            w.tick = t;
            assert_eq!(press(&mut w), Some(REFUSE_A_COFFER), "{wipe_h} h, tick {t}");
        }
        climb(&mut w, 0);
        w.tick = opens - COUNT - 1;
        assert_eq!(press(&mut w), None, "{wipe_h} h");
        assert!(w.beacons.b[BEACON_COFFER].opens_at < opens);
    }
    // No wipe behind the hour: the crown has had its day, and the summit is
    // anybody's again.
    let mut w = world();
    w.tick = 167 * HOUR;
    assert_eq!(press(&mut w), Some(REFUSE_A_COFFER));
    w.tick = 168 * HOUR;
    assert_eq!(press(&mut w), None);
}
