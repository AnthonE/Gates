//! The island's announced things through a real `ShardCore` tick: everybody
//! hears of a crate once, a late joiner hears of one already down, and one
//! that is over is told gone even to a client that lost its place.

use client_core::core::{ClientCore, BEACON_COMING, BEACON_GONE, BEACON_LANDED, BEACON_OPEN};
use protocol::WireBeacon;
use server::core::{Lane, ShardCore};
use server::stats::ShardStats;
use sim_core::beacon::{lands_at, Beacon, BEACON_PLANE};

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
    b.opens_at = lands_at(&b) + 90;
    r.core.world.beacons.b[BEACON_PLANE] = b;
    assert_eq!(r.tick(0), vec![(0, BEACON_COMING)]);
    assert_eq!(r.clients[0].beacons[0], WireBeacon::of(&b));
    assert_eq!(r.tick(0), vec![], "told once");

    // Down on the client's own clock, with nothing said by the shard.
    r.core.world.tick = lands_at(&b);
    let gone = f64::from((lands_at(&b) - 5_000) as u32) * 1000.0 / 30.0;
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
