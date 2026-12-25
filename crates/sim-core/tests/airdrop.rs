//! The supply drop (`beacon.rs`): the plane comes on its minute, lets go over
//! ground a crate can lie on, and the crate is a bag nobody owns the moment
//! its lock runs out and not a tick before.

use sim_core::backpack::{BackpackContent, SUPPLY_OWNER};
use sim_core::beacon::{self, Beacon, BeaconDef, Beacons, BEACON_PLANE, BEACON_SIGNAL};
use sim_core::fmath::fabs;
use sim_core::gather::{GatherContent, ItemStack};
use sim_core::limits::INV_SLOTS;
use sim_core::loot::{LootContent, LootEntryDef, LootTableDef, LOOT_GREEN, LOOT_SUPPLY};
use sim_core::movement::Body;
use sim_core::survival::{REFUSE_C_BUSY, REFUSE_C_GROUND, REFUSE_C_LATE, REFUSE_C_TOWN};
use sim_core::terrain::ISLAND_SIZE;
use sim_core::works::{ACT_FINALE, LAST_LEAD_TICKS};
use sim_core::world::{Command, World, EV_BAG_DROPPED, EV_CONSUME_REFUSED, EV_TRUST};

const SEED: u64 = 20260731;
/// What each table pays in this fixture, by item.
const SUPPLY: u16 = 0;
const EARLY: u16 = 1;

fn def() -> BeaconDef {
    BeaconDef {
        first: 600,
        every: 9_000,
        jitter: 1_200,
        lock: 120,
        keep: 900,
        min_awake: 1,
        container: LOOT_SUPPLY as u8,
        early_container: LOOT_GREEN as u8,
        early_rolls: 3,
        until_unlock: 1,
        ..BeaconDef::INERT
    }
}

/// A table of one certain row.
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

/// One player awake on an armed island.
fn world(seed: u64, salt: u64) -> World {
    let mut w = World::new(seed);
    w.gather = GatherContent::probe_fixture();
    w.backpack = BackpackContent::probe_fixture();
    w.backpack.base_ticks = 1_800;
    w.loot = LootContent::EMPTY;
    w.loot.tables[LOOT_SUPPLY] = pays(SUPPLY);
    w.loot.tables[LOOT_GREEN] = pays(EARLY);
    w.beacon_def = def();
    w.arc.salt = salt;
    w.tick(&[Command::Join { id: 1 }]);
    w
}

/// The `n`th plane's departure tick, found the way the sim finds it.
fn departure(def: &BeaconDef, seed: u64, salt: u64, n: u64) -> u64 {
    let from = def.first + n * def.every;
    (from..from + def.every)
        .find(|&t| beacon::departs(def, seed, salt, t).is_some())
        .expect("a plane every cycle")
}

/// Run the world's tick `t` as if every one before it had passed.
fn skip_to(w: &mut World, t: u64) {
    w.tick = t;
    w.tick(&[]);
}

fn send(w: &mut World, n: u64) -> Beacon {
    let t = departure(&w.beacon_def, w.seed, w.arc.salt, n);
    skip_to(w, t);
    w.beacons.b[BEACON_PLANE]
}

#[test]
fn unarmed_nothing_comes() {
    let mut w = world(SEED, 7);
    w.beacon_def = BeaconDef::INERT;
    for t in 0..40_000 {
        assert_eq!(beacon::departs(&w.beacon_def, SEED, 7, t), None);
    }
    skip_to(&mut w, 600);
    assert_eq!(w.beacons, Beacons::default());
}

#[test]
fn one_plane_a_cycle_inside_its_window_and_the_salt_moves_it() {
    let d = def();
    let times = |salt: u64| -> Vec<u64> {
        (0..d.first + 20 * d.every)
            .filter(|&t| beacon::departs(&d, SEED, salt, t).is_some())
            .collect()
    };
    let a = times(7);
    assert_eq!(a.len(), 20);
    for (n, t) in a.iter().enumerate() {
        let late = t - (d.first + n as u64 * d.every);
        assert!(late < d.jitter, "plane {n} was {late} ticks late");
    }
    assert_ne!(a, times(8), "the public seed alone tells the time");
}

#[test]
fn every_landing_is_ground_that_takes_a_crate() {
    for seed in [SEED, 1, 42, 9001] {
        let mut w = world(seed, 3);
        let mut landed = 0;
        for n in 0..40 {
            w.beacons = Beacons::default();
            let b = send(&mut w, n);
            if !b.live() {
                continue;
            }
            landed += 1;
            let (x, _, z) = b.pos();
            // The record is quantized a hair off the point that was asked.
            assert!(
                sim_core::terrain::ground(seed, &w.haven, x, z)
                    > sim_core::terrain::BEACH_MAX_H - 0.1,
                "seed {seed} plane {n} landed in the surf at ({x}, {z})"
            );
            assert!(
                sim_core::terrain::ground_slope(seed, &w.haven, x, z) < 0.4
                    && !sim_core::terrain::build_reserved(&w.haven, x, z, 19.0),
                "seed {seed} plane {n} landed at ({x}, {z})"
            );
            assert!(b.sane());
            // In the air before it lets go, in from the sea's side.
            assert!(
                b.at > w.tick - 1
                    && b.opens_at == beacon::lands_at(BEACON_PLANE, &b) + w.beacon_def.lock
            );
            assert!(beacon::plane_at(BEACON_PLANE, &b, w.tick as f64).is_some());
        }
        assert!(
            landed >= 38,
            "seed {seed}: only {landed} of 40 found ground"
        );
    }
}

#[test]
fn a_different_salt_lands_elsewhere() {
    let (a, b) = (send(&mut world(SEED, 3), 0), send(&mut world(SEED, 4), 0));
    assert!(a.live() && b.live());
    assert_ne!((a.qx, a.qz), (b.qx, b.qz));
}

#[test]
fn the_flight_is_one_line_and_the_crate_falls_off_it() {
    let b = send(&mut world(SEED, 3), 0);
    let (x, y, z) = b.pos();
    let (px, py, pz) =
        beacon::plane_at(BEACON_PLANE, &b, b.at as f64).expect("overhead as it lets go");
    assert!(fabs(px - x) < 0.01 && fabs(pz - z) < 0.01);
    assert_eq!(beacon::crate_y(&b, b.at as f64), Some(py));
    assert_eq!(beacon::crate_y(&b, b.at as f64 - 1.0), None);
    let down = beacon::lands_at(BEACON_PLANE, &b);
    assert!(fabs(beacon::crate_y(&b, down as f64).unwrap() - y) < 0.001);
    assert!(beacon::crate_y(&b, down as f64 - 2.0).unwrap() > y);
    // It enters and leaves off the island, whichever way it flies.
    for yaw in 0..=255u8 {
        let b = Beacon { yaw, ..b };
        let seen: Vec<_> = (0..12_000)
            .map(|i| b.at as f64 + (i - 6_000) as f64)
            .filter_map(|t| beacon::plane_at(BEACON_PLANE, &b, t))
            .collect();
        let island = 0.0..ISLAND_SIZE;
        let off = |p: &(f32, f32, f32)| !island.contains(&p.0) || !island.contains(&p.2);
        assert!(off(&seen[0]) && off(seen.last().unwrap()), "yaw {yaw}");
    }
}

/// The bags the crate stood up, and what is in the first.
fn crates(w: &World) -> Vec<(u32, Vec<ItemStack>)> {
    w.backpacks
        .entries()
        .iter()
        .filter(|b| b.owner == SUPPLY_OWNER)
        .map(|b| {
            (
                b.id,
                b.items.iter().filter(|s| s.count > 0).copied().collect(),
            )
        })
        .collect()
}

#[test]
fn it_opens_on_its_tick_once_and_clears_when_it_is_emptied() {
    let mut w = world(SEED, 3);
    w.works.unlocks = 1;
    let b = send(&mut w, 0);
    skip_to(&mut w, b.opens_at - 1);
    assert!(crates(&w).is_empty(), "open before its lock ran out");
    w.tick(&[]);
    assert!(w
        .events
        .entries()
        .iter()
        .any(|e| e.code == EV_BAG_DROPPED && e.b == SUPPLY_OWNER));
    let open = crates(&w);
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].1.len(), 1);
    assert_eq!((open[0].1[0].item, open[0].1[0].count), (SUPPLY, 2));
    assert_eq!(w.beacons.b[BEACON_PLANE].bag, open[0].0);
    for _ in 0..90 {
        w.tick(&[]);
    }
    assert_eq!(crates(&w).len(), 1, "it opened twice");
    // Anybody's: a stranger empties it, and the island forgets it.
    let (seed, (x, _, z)) = (w.seed, b.pos());
    w.players[0].inv = [ItemStack::default(); INV_SLOTS];
    w.players[0].body = Body::at(seed, &w.haven, x + 1.0, z);
    w.tick(&[Command::Loot { id: 1 }]);
    let told = w.events.entries().iter().any(|e| e.code == EV_TRUST);
    assert!(!told, "it is nobody's, so nobody was robbed");
    assert!(crates(&w).is_empty());
    assert_eq!(w.players[0].inv[0].item, SUPPLY);
    for _ in 0..31 {
        w.tick(&[]);
    }
    assert_eq!(w.beacons, Beacons::default());
}

#[test]
fn until_the_unlock_it_pays_the_early_table() {
    let mut w = world(SEED, 3);
    let b = send(&mut w, 0);
    skip_to(&mut w, b.opens_at);
    let open = crates(&w);
    // Three rolls of two.
    assert_eq!((open[0].1[0].item, open[0].1[0].count), (EARLY, 6));
    // Nobody comes: the mark goes on its own clock, the bag stays.
    skip_to(&mut w, (b.opens_at + def().keep).next_multiple_of(30));
    assert_eq!(w.beacons, Beacons::default());
    assert_eq!(crates(&w).len(), 1);
}

#[test]
fn no_plane_for_an_empty_island_or_a_busy_slot() {
    let mut w = world(SEED, 3);
    w.players[0].sleeping = true;
    assert!(!send(&mut w, 0).live(), "it flew for a sleeper");
    w.players[0].sleeping = false;
    let first = send(&mut w, 1);
    assert!(first.live());
    // Its crate still shut (a lock longer than the cycle): the next is refused.
    w.beacons.b[BEACON_PLANE].opens_at = u64::MAX;
    let mut held = first;
    held.opens_at = u64::MAX;
    assert_eq!(send(&mut w, 2), held);
}

#[test]
fn a_restart_mid_fall_still_lands_it() {
    let mut a = world(SEED, 3);
    let b = send(&mut a, 0);
    skip_to(&mut a, b.at + 60);
    let mut blob = vec![0u8; sim_core::worldsave::WORLD_SAVE_MAX_BYTES];
    let n = a.save_world(&mut blob).unwrap();
    let mut c = world(SEED, 3);
    c.load(&blob[..n]).unwrap();
    assert_eq!(c.beacons, a.beacons);
    assert_eq!(c.tick, a.tick);
    skip_to(&mut c, b.opens_at);
    assert_eq!(crates(&c).len(), 1);
    // A record off the island is refused whole.
    a.beacons.b[BEACON_PLANE].qx = -5;
    let n = a.save_world(&mut blob).unwrap();
    assert_eq!(
        c.load(&blob[..n]),
        Err(sim_core::worldsave::WorldSaveError::BadBeacon)
    );
}

#[test]
fn two_worlds_agree_and_the_hash_sees_it() {
    let (mut a, mut b) = (world(SEED, 3), world(SEED, 3));
    let quiet = a.state_hash();
    let t = departure(&a.beacon_def, SEED, 3, 0);
    for w in [&mut a, &mut b] {
        skip_to(w, t);
        for _ in 0..60 {
            w.tick(&[]);
        }
    }
    assert_eq!(a.state_hash(), b.state_hash());
    assert_ne!(a.state_hash(), quiet);
    b.beacons.b[BEACON_PLANE].yaw ^= 1;
    assert_ne!(a.state_hash(), b.state_hash());
}

/// What calls a plane in this fixture, and where player 1 carries it.
const SIGNAL: u16 = 2;
const IN_SLOT: usize = 3;

/// [`world`] with a signal in player 1's belt, standing where a scheduled
/// crate would have landed.
fn holding() -> World {
    let mut w = world(SEED, 3);
    w.beacon_def.signal = SIGNAL;
    w.beacon_def.signal_lock = 60;
    let b = send(&mut w, 0);
    w.beacons = Beacons::default();
    let (x, _, z) = b.pos();
    w.players[0].body = Body::at(w.seed, &w.haven, x, z);
    w.players[0].inv[IN_SLOT] = ItemStack {
        item: SIGNAL,
        count: 1,
        ..ItemStack::EMPTY
    };
    w
}

/// Set it off: the refusal, or `None` when a plane was called.
fn set_off(w: &mut World) -> Option<u32> {
    w.tick(&[Command::Consume {
        id: 1,
        slot: IN_SLOT as u8,
    }]);
    let mut ev = w.events.entries().iter();
    let no = ev.find(|e| e.code == EV_CONSUME_REFUSED).map(|e| e.b);
    let kept = w.players[0].inv[IN_SLOT].count == 1;
    assert_eq!(kept, no.is_some(), "spent when refused, or kept when not");
    no
}

#[test]
fn a_signal_calls_a_plane_to_its_feet_beside_the_scheduled_one() {
    let mut w = holding();
    let me = w.players[0].body;
    let flying = send(&mut w, 1);
    assert!(flying.live());
    let (tick, quiet) = (w.tick, w.state_hash());
    assert_eq!(set_off(&mut w), None);
    let b = w.beacons.b[BEACON_SIGNAL];
    assert_eq!((b.qx, b.qz), (me.qx, me.qz));
    assert!(b.sane() && b.at > tick);
    assert_eq!(b.opens_at, beacon::lands_at(BEACON_SIGNAL, &b) + 60);
    assert!(beacon::plane_at(BEACON_SIGNAL, &b, tick as f64 + 1.0).is_some());
    assert_ne!(w.state_hash(), quiet);
    // Its slot is its own, and it pays and clears as the scheduled one does.
    assert_eq!(w.beacons.b[BEACON_PLANE], flying);
    w.beacons.b[BEACON_PLANE] = Beacon::default();
    skip_to(&mut w, b.opens_at);
    let open = crates(&w);
    assert_eq!((open[0].1[0].item, open[0].1[0].count), (EARLY, 6));
}

#[test]
fn a_refused_signal_stays_in_the_hand() {
    let mut w = holding();
    w.beacons.b[BEACON_SIGNAL].at = 1;
    w.beacons.b[BEACON_SIGNAL].opens_at = u64::MAX;
    assert_eq!(set_off(&mut w), Some(REFUSE_C_BUSY));
    w.beacons = Beacons::default();

    let t = w.haven.town;
    w.players[0].body = Body::at(w.seed, &w.haven, t.x, t.z);
    assert_eq!(set_off(&mut w), Some(REFUSE_C_TOWN));

    // On the ziggurat's ground: nobody's, and no place for a crate.
    let z = w.haven.ziggurat;
    w.players[0].body = Body::at(w.seed, &w.haven, z.x + 34.0, z.z);
    assert_eq!(set_off(&mut w), Some(REFUSE_C_GROUND));
}

/// No plane comes, called or not, with a crate the wipe would take shut.
#[test]
fn no_plane_sets_out_for_an_island_that_ends_first() {
    let run = |over: Option<u64>| {
        let mut w = holding();
        if let Some(over) = over {
            let d = &mut w.works_def.defs[0];
            (d.act, d.ends, d.fallback_at) = (ACT_FINALE, true, over - LAST_LEAD_TICKS);
            w.works_def.count = 1;
        }
        let plane = send(&mut w, 1);
        let refused = set_off(&mut w);
        (plane, refused, w.beacons.b[BEACON_SIGNAL])
    };
    let (plane, refused, called) = run(None);
    assert!(plane.live() && called.live() && refused.is_none());
    for late in [false, true] {
        let ends = |b: &Beacon| Some(b.opens_at + u64::from(!late));
        assert_eq!(run(ends(&plane)).0.live(), !late);
        let (_, refused, b) = run(ends(&called));
        assert_eq!((refused, b.live()), (late.then_some(REFUSE_C_LATE), !late));
    }
}
