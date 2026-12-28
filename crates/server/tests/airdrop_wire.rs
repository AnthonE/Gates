//! The island's announced things through a real `ShardCore` tick: everybody
//! hears of a crate once, a late joiner hears of one already down, and one
//! that is over is told gone even to a client that lost its place.

use client_core::core::{
    ClientCore, BEACON_COMING, BEACON_GONE, BEACON_LANDED, BEACON_OPEN, BEACON_SOON,
};
use protocol::WireBeacon;
use server::core::{Lane, ShardCore};
use server::stats::ShardStats;
use sim_core::beacon::{coffer, lands_at, Beacon, BEACON_COFFER, BEACON_PLANE, BEACON_STAR, SPENT};

const SEED: u64 = 20_260_731;

struct Rig {
    core: Box<ShardCore>,
    stats: ShardStats,
    clients: Vec<ClientCore>,
}

impl Rig {
    fn join(&mut self) {
        let slot = self.clients.len();
        let id = protocol::player_id(1, slot);
        assert!(self.core.connect(slot, id));
        let tick = self.core.world.tick as u32;
        self.clients.push(ClientCore::with_haven(
            SEED,
            id,
            tick,
            self.core.world.haven,
        ));
    }

    /// One tick, and what slot `s` hears of the beacons in it.
    fn tick(&mut self, s: usize) -> Vec<(u8, u8)> {
        let clients = &mut self.clients;
        self.core.tick_bare(&self.stats, |lane, slot, bytes| {
            if lane == Lane::Event {
                clients[slot].on_stream(bytes).expect("decodes");
            }
            true
        });
        std::iter::from_fn(|| clients[s].pop_beacon_event()).collect()
    }
}

#[test]
fn everybody_hears_of_a_crate_and_a_late_joiner_too() {
    let mut r = Rig {
        core: Box::new(ShardCore::new(SEED)),
        stats: ShardStats::default(),
        clients: Vec::new(),
    };
    r.core.world.tick = 5_000;
    r.join();
    for _ in 0..3 {
        assert_eq!(r.tick(0), vec![]);
    }
    let mut b = Beacon {
        at: 5_300,
        qx: 60_000,
        qy: 1_200,
        qz: 70_000,
        yaw: 9,
        ..Beacon::default()
    };
    b.opens_at = lands_at(BEACON_PLANE, &b) + 90;
    r.core.world.beacons.b[BEACON_PLANE] = b;
    assert_eq!(r.tick(0), vec![(0, BEACON_COMING)]);
    assert_eq!(r.clients[0].beacons[0], WireBeacon::of(&b));
    assert_eq!(r.tick(0), vec![], "told once");

    // Down on the client's own clock, with nothing said by the shard.
    r.core.world.tick = lands_at(BEACON_PLANE, &b);
    let gone = f64::from((lands_at(BEACON_PLANE, &b) - 5_000) as u32) * 1000.0 / 30.0;
    r.clients[0].advance(1.0);
    assert_eq!(r.clients[0].pop_beacon_event(), None);
    for _ in 0..(gone / 100.0) as usize + 2 {
        r.clients[0].advance(100.0);
    }
    assert_eq!(r.clients[0].pop_beacon_event(), Some((0, BEACON_LANDED)));
    assert_eq!(r.clients[0].pop_beacon_event(), None);

    // Somebody who joins now hears where it is, and that it is down: no
    // plane is crossing any more.
    r.join();
    assert_eq!(r.tick(1), vec![]);
    assert_eq!(r.clients[1].beacons[0], WireBeacon::of(&b));
    r.clients[1].advance(1.0);
    assert_eq!(r.clients[1].pop_beacon_event(), Some((0, BEACON_LANDED)));
    assert_eq!(r.clients[1].pop_beacon_event(), None);

    // The world would clear a slot whose bag is not standing: a real one.
    let bag = {
        let w = &mut r.core.world;
        w.backpack = sim_core::backpack::BackpackContent::probe_fixture();
        let mut items = [sim_core::gather::ItemStack::EMPTY; sim_core::limits::INV_SLOTS];
        items[0].count = 1;
        let mut ev = std::mem::take(&mut w.events);
        let id = w.backpacks.stand_up(
            &w.backpack,
            b.qx,
            b.qy,
            b.qz,
            sim_core::backpack::SUPPLY_OWNER,
            &items,
            w.tick,
            &mut ev,
        );
        w.events = ev;
        id.expect("a bag")
    };
    r.core.world.beacons.b[BEACON_PLANE].bag = bag;
    r.core.world.beacons.b[BEACON_PLANE].opens_at = r.core.world.tick;
    assert_eq!(r.tick(0), vec![(0, BEACON_OPEN)]);
    // Joining on an open crate is told by its mark, not a toast.
    r.join();
    assert_eq!(r.tick(2), vec![]);
    assert!(r.clients[2].beacons[0].is_some_and(|b| b.open));

    // Over, to a client whose lane was restarted meanwhile.
    r.core.world.beacons = Default::default();
    r.core.clients[0].ev_resync();
    assert_eq!(r.tick(0), vec![(0, BEACON_GONE)]);
    assert_eq!(r.clients[0].beacons, [None; 4]);
    assert_eq!(r.clients[1].beacons, [None; 4]);
}

/// The coffer is counting from the tick it is forced: nobody is ever told it
/// is coming, a late joiner hears what is left, everybody hears its last
/// minute once, and at rest it is gone from every client.
#[test]
fn the_coffer_is_told_as_counting_and_forgotten_at_rest() {
    let c = BEACON_COFFER as u8;
    let mut r = Rig {
        core: Box::new(ShardCore::new(SEED)),
        stats: ShardStats::default(),
        clients: Vec::new(),
    };
    r.core.world.tick = 5_000;
    r.join();
    for _ in 0..3 {
        assert_eq!(r.tick(0), vec![]);
    }
    let now = r.core.world.tick;
    let b = coffer(&r.core.world.haven, now, 2_100).expect("this seed has a ziggurat");
    r.core.world.beacons.b[BEACON_COFFER] = b;
    let mut heard = r.tick(0);
    let run = |r: &mut Rig, s: usize, ms: f64| {
        let mut out = Vec::new();
        for _ in 0..(ms / 100.0) as usize {
            r.clients[s].advance(100.0);
            out.extend(std::iter::from_fn(|| r.clients[s].pop_beacon_event()));
        }
        out
    };
    heard.extend(run(&mut r, 0, 5_000.0));
    assert_eq!(heard, vec![(c, BEACON_LANDED)]);
    // 70 s in all: its last minute begins ten seconds in.
    assert_eq!(run(&mut r, 0, 7_000.0), vec![(c, BEACON_SOON)]);
    assert_eq!(run(&mut r, 0, 7_000.0), vec![]);

    r.core.world.tick = now + 600;
    r.join();
    assert_eq!(r.tick(1), vec![]);
    assert_eq!(run(&mut r, 1, 3_000.0), vec![(c, BEACON_LANDED)]);

    r.core.world.beacon_def.coffer.count = 2_100;
    r.core.world.beacon_def.coffer.rest = 9_000;
    r.core.world.beacons.b[BEACON_COFFER].bag = SPENT;
    let (cold, act) = (b.opens_at as u32 + 9_000, |r: &mut Rig, s| {
        r.core.world.works_def.count = 1;
        r.core.world.works_def.defs[0].act = 2;
        r.core.world.works.w[0].state = s;
    });
    act(&mut r, sim_core::works::WORK_OPEN);
    assert_eq!(r.tick(1), vec![(c, BEACON_GONE)]);
    assert_eq!(r.clients[1].beacons, [None; 4]);
    assert_eq!(r.clients[1].coffer_cold, cold);
    // Whoever joins while it rests hears how long, and nothing is said.
    r.join();
    assert_eq!(r.tick(2), vec![]);
    assert_eq!(r.clients[2].coffer_cold, cold);
    act(&mut r, sim_core::works::WORK_SEALED);
    r.tick(2);
    assert_eq!(r.clients[2].coffer_cold, sim_core::beacon::COFFER_SHUT);
}

/// A star is open from the tick it lands, so the shard's word of that and
/// the client's own clock race: whichever is first, its landing is said once.
#[test]
fn a_star_is_said_once_as_it_lands() {
    use protocol::{encode_event_beacon, MAX_STREAM_MSG_BYTES};
    let i = BEACON_STAR as u8;
    let b = WireBeacon {
        at: 5_300,
        opens_at: 5_300,
        qx: 60_000,
        qy: 1_200,
        qz: 70_000,
        ..WireBeacon::default()
    };
    let haven = sim_core::terrain::haven(SEED);
    for open_at_ms in [8_000.0, 13_000.0] {
        let mut c = ClientCore::with_haven(SEED, 1, 5_000, haven);
        let hear = |c: &mut ClientCore, open: bool| {
            let mut buf = [0u8; MAX_STREAM_MSG_BYTES];
            let n = encode_event_beacon(i, Some(&WireBeacon { open, ..b }), 0, &mut buf).unwrap();
            c.on_stream(&buf[..n]).unwrap();
        };
        hear(&mut c, false);
        let mut heard = Vec::new();
        for ms in 0..160 {
            if f64::from(ms) * 100.0 == open_at_ms {
                hear(&mut c, true);
            }
            c.advance(100.0);
            heard.extend(std::iter::from_fn(|| c.pop_beacon_event()));
        }
        assert_eq!(heard, vec![(i, BEACON_LANDED)], "open at {open_at_ms} ms");
    }
    // Joined with it already lying there: its mark, and nothing said.
    let mut c = ClientCore::with_haven(SEED, 1, 6_000, haven);
    let mut buf = [0u8; MAX_STREAM_MSG_BYTES];
    let n = encode_event_beacon(i, Some(&WireBeacon { open: true, ..b }), 0, &mut buf).unwrap();
    c.on_stream(&buf[..n]).unwrap();
    c.advance(100.0);
    assert_eq!(c.pop_beacon_event(), None);
}
